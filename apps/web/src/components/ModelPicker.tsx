import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { showInList } from "../showInList";
import { Check, ChevronDown, Search, Star, Zap } from "lucide-react";
import { errorText } from "../api";
import { windowLabel } from "../contextWindows";
import { sameModel, setFavoriteModel, useFavoriteModels, type FavoriteModel } from "../favoriteModels";
import { useMenu } from "../hooks/useMenu";
import { keysHere } from "../keyboard/keys";
import { effortIsAllowed, modelIsAllowed, modelsOf, replyLimit } from "../modelChoices";
import { EFFORT_DEFAULTS, getNativeEffortOptions, localModelRoleHint, resolveEffortForModel, speedForModel } from "../modelEfforts";
import { type OwnModels, formatModelLabel, formatProviderName, ownModel, sanitizeModelId } from "../modelLabels";
import type { DiscoveredModel, ProviderInstanceConfig, SystemStatusPayload } from "../types";
import { openAgents, useSignedIn } from "../codingAgents";
import { ProviderLogo } from "./AgentLogo";
import { EffortMenu, SpeedPart } from "./EffortMenu";
import { ModelIcon } from "./ModelIcon";
import { formatTokenBudget } from "./TokenBudgetControl";
import { quotaOf, type ModelQuota } from "../usage/modelQuota";
import { totalOf } from "../usage/total";
import { Meter, TONE } from "../usage/Meter";
import { Tooltip } from "./Tooltip";

const LOCAL = "fleet-local";
const TRUSTED_ROUTER = "fleet-trustedrouter";
const ORCHESTRATOR = "frontier-orchestrator";
const PERSISTENT = "persistent-orchestrator";
/** What the left side calls the models someone marked. No provider has this id. */
const FAVORITES = "favorites";
const STAR_KEYS = "⌥↵";

/** Dialog width below which providers become a row of chips above the models. */
const NARROW = 480;

type Family = "nb" | "native" | "custom";
const FAMILIES: Record<Family, string> = { nb: "NB Harness", native: "Native", custom: "Custom" };

function familyOf(p: ProviderInstanceConfig): Family {
  if ([LOCAL, PERSISTENT, TRUSTED_ROUTER].includes(p.id) || p.provider_tier === "local") return "nb";
  return p.provider_tier === "frontier" || p.provider_tier === "orchestrator" ? "native" : "custom";
}

/** Models reached through an API get their tools from NB Code instead. */
const hasOwnHarness = (p: ProviderInstanceConfig) => p.driver !== "open_ai_compat" && p.driver !== "anthropic_api";

const nameOf = (p: ProviderInstanceConfig) => formatProviderName(p.id, p.display_name);

interface Choice {
  provider: ProviderInstanceConfig;
  model: DiscoveredModel;
  label: string;
}

const QUOTA_TONE: Record<ModelQuota["tone"], string> = { bad: "text-[var(--danger)]", warn: "text-[var(--warning)]", quiet: "text-[var(--fg-muted)]" };

const routeOf = ({ provider, model }: Choice): FavoriteModel => ({ provider_id: provider.id, model: sanitizeModelId(model.id) });

/** Models the owner trained carry a badge of their own. */
const OwnBadge = ({ own, className = "" }: { own: OwnModels; className?: string }) => (
  <span title={own.title} data-own-model="true" className={`shrink-0 rounded bg-[var(--warning)]/8 px-1 py-px text-[10px] font-semibold tracking-wide text-[var(--warning)] ${className}`}>
    {own.badge}
  </span>
);

function Allowance({ quota, model, provider }: { quota: ModelQuota; model?: string; provider?: string }) {
  const { remaining, text, tone, title, resets } = quota;
  return (
    <span className={`nb-allowance ${QUOTA_TONE[tone]}`} title={[title, resets].filter(Boolean).join(" ")}>
      <span><span data-model-quota={model} data-quota={provider}>{text}</span>{remaining != null && text.endsWith("%") && " left"}</span>
      {remaining != null && (
        <Meter parts={[{ width: Math.min(100, Math.max(0, remaining)), color: TONE[tone === "quiet" ? "good" : tone] }]} />
      )}
    </span>
  );
}

export const ModelPicker = memo(function ModelPicker({
  children,
  providers,
  modelsByProvider,
  sys,
  providerId,
  model,
  effort,
  speed = "",
  onOpenProviders,
  onEnsureModels,
  onChange,
  onNotify,
}: {
  children?: ReactNode;
  providers: ProviderInstanceConfig[];
  modelsByProvider: Record<string, DiscoveredModel[]>;
  sys: SystemStatusPayload | null;
  providerId: string;
  model: string;
  effort: string;
  speed?: string;
  onOpenProviders?: () => void;
  onEnsureModels: (pid: string, describe?: string) => void;
  onChange: (nextProvider: string, nextModel: string, nextEffort: string, nextSpeed: string) => void;
  onNotify?: (msg: string) => void;
}) {
  const { open, setOpen, wrapRef, triggerRef } = useMenu();
  const gov = sys?.model_governance;
  const modelId = sanitizeModelId(model);
  const own = ownModel(modelId);

  const offered = useMemo(() => {
    const on = providers.filter((p) => p.enabled && (p.id !== ORCHESTRATOR || modelIsAllowed(gov, p.id, "auto")));
    const order: Family[] = ["nb", "native", "custom"];
    // The ones that choose a model for you come first in their group.
    const rank = (p: ProviderInstanceConfig) => order.indexOf(familyOf(p)) * 4 + ([LOCAL, ORCHESTRATOR].includes(p.id) ? 0 : p.id === PERSISTENT ? 1 : 2);
    return on.sort((a, b) => rank(a) - rank(b));
  }, [providers, gov]);

  useEffect(() => {
    onEnsureModels(providerId);
  }, [providerId]);
  useEffect(() => {
    if (!open) return;
    for (const p of offered) onEnsureModels(p.id);
  }, [open]);

  const selected = offered.find((p) => p.id === providerId && modelIsAllowed(gov, providerId, modelId));
  const details = modelsByProvider[providerId]?.find((m) => sanitizeModelId(m.id) === modelId);
  useEffect(() => {
    if (details?.undescribed) onEnsureModels(providerId, details.id);
  }, [providerId, details?.id, details?.undescribed]);
  const effortsOf = (pid: string, m: DiscoveredModel | undefined) =>
    getNativeEffortOptions(pid, m, (id) => effortIsAllowed(gov, id));
  const efforts = effortsOf(providerId, details);
  const currentEffort = resolveEffortForModel(effort, efforts).effort;

  const choose = ({ provider, model: next, label }: Choice) => {
    const match = resolveEffortForModel(effort, effortsOf(provider.id, next));
    const sameRoute = provider.id === providerId && sanitizeModelId(next.id) === modelId;
    onChange(provider.id, next.id, match.effort, speedForModel(speed, sameRoute ? details?.speeds : [], next.speeds));
    if (match.remappedFrom && match.remappedLabel) {
      const before = EFFORT_DEFAULTS[match.remappedFrom]?.label ?? match.remappedFrom;
      onNotify?.(`${label} doesn't have ${before} effort, so it's set to ${match.remappedLabel}`);
    }
    setOpen(false);
    triggerRef.current?.focus();
  };

  const pick = selected && sys?.orchestrator_preview;
  const willUse = pick && modelIsAllowed(gov, pick.provider_id, pick.model) ? pick : null;
  const modelName = !selected
    ? "Choose a model"
    : selected.id === PERSISTENT || (selected.id === ORCHESTRATOR && (!model || model === "auto"))
      ? nameOf(selected)
      : formatModelLabel(model, details?.name);
  const harness =
    !selected || selected.id === ORCHESTRATOR ? null : hasOwnHarness(selected) ? nameOf(selected).replace(/^OpenAI /, "").split(" ")[0] : "NB";

  const speeds = selected && details?.speeds;
  const changeSpeed = (next: string) => onChange(providerId, model, currentEffort, next);
  const controls = (
    <>
      {selected && efforts.length > 0 && (
        <EffortMenu
          options={efforts}
          value={currentEffort}
          onChange={(next) => onChange(providerId, model, next, speed)}
          speeds={open ? undefined : speeds}
          speed={speed}
          onSpeed={changeSpeed}
        />
      )}
      {children}
    </>
  );

  return (
    <div className="nb-model-group flex min-w-0 max-w-full items-center">
      <div ref={wrapRef} className="relative flex min-w-0">
        <Tooltip
          label={modelName}
          hint={
            selected?.id === ORCHESTRATOR && willUse
              ? `Would use ${formatModelLabel(willUse.model)} right now`
              : harness === "NB"
                ? own ? `${own.title}, in the NB Harness` : "Runs in the NB Harness"
                : harness && selected
                  ? hasOwnHarness(selected)
                    ? `Runs in ${nameOf(selected)}'s own harness`
                    : `${nameOf(selected)} answers, and NB Code does the work`
                  : "Choose a model"
          }
          side="top"
          disabled={open}
        >
          <button
            ref={triggerRef}
            type="button"
            data-model-picker-trigger="true"
            aria-label={`Model: ${modelName}`}
            aria-haspopup="dialog"
            aria-expanded={open}
            onClick={() => setOpen(!open)}
            className={`nb-composer-pick min-w-0 touch:min-w-11 text-xs text-[var(--fg)] ${open ? "nb-composer-pick-open" : ""}`}
          >
            <ModelIcon model={selected ? modelId : ""} provider={selected} className="size-3.5" />
            <span data-fit-name="true" className="nb-c-hide-10 min-w-14 max-w-[210px] truncate">
              {modelName.startsWith("Claude ") ? (
                <>
                  <span className="nb-c-hide-2">Claude </span>
                  {modelName.slice(7)}
                </>
              ) : (
                modelName
              )}
            </span>
            {harness === "NB" && own ? (
              <OwnBadge own={own} className="nb-c-hide-4" />
            ) : harness && (
              <span
                className={`nb-c-hide-4 shrink-0 rounded px-1 py-px text-[10px] ${
                  harness === "NB" ? "bg-[var(--success)]/8 text-[var(--success)]" : "bg-[var(--accent-soft)] text-[var(--accent)]"
                }`}
              >
                {harness === "NB" ? "NB" : `via ${harness}`}
              </span>
            )}
            <ChevronDown className={`nb-c-hide-1 size-3 shrink-0 opacity-60 transition-transform ${open ? "rotate-180" : ""}`} />
          </button>
        </Tooltip>
        {open && (
          <ModelDialog
            controls={controls}
            speedControl={speeds?.length ? (
              <SpeedPart key={`${providerId}:${modelId}`} speeds={speeds} value={speed} onChange={changeSpeed} />
            ) : null}
            activeModel={modelName}
            offered={offered}
            modelsByProvider={modelsByProvider}
            sys={sys}
            providerId={providerId}
            modelId={modelId}
            willUse={sys?.orchestrator_preview ? formatModelLabel(sys.orchestrator_preview.model) : null}
            onChoose={choose}
            onNotify={onNotify}
            onManage={
              onOpenProviders &&
              (() => {
                setOpen(false);
                onOpenProviders();
              })
            }
          />
        )}
      </div>

      {!open && controls}
    </div>
  );
});

function ModelDialog({
  controls,
  speedControl,
  activeModel,
  offered,
  modelsByProvider,
  sys,
  providerId,
  modelId,
  willUse,
  onChoose,
  onNotify,
  onManage,
}: {
  controls: ReactNode;
  speedControl: ReactNode;
  activeModel: string;
  offered: ProviderInstanceConfig[];
  modelsByProvider: Record<string, DiscoveredModel[]>;
  sys: SystemStatusPayload | null;
  providerId: string;
  modelId: string;
  willUse: string | null;
  onChoose: (choice: Choice) => void;
  onNotify?: (msg: string) => void;
  onManage?: () => void;
}) {
  const boxRef = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState({ below: false, height: 400, left: 0, width: 560, top: undefined as number | undefined });
  const [query, setQuery] = useState("");
  const signedIn = useSignedIn();
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const searching = words.length > 0;
  const favorites = useFavoriteModels();
  const isFavorite = (choice: Choice) => favorites.some((one) => sameModel(one, routeOf(choice)));
  /** The favorites when their list was opened. One that loses its star stays there until then, in case that was a slip. */
  const [kept, setKept] = useState(favorites);
  const isCurrent = ({ provider, model }: Choice) => provider.id === providerId && sanitizeModelId(model.id) === modelId;

  const choicesOf = (provider: ProviderInstanceConfig): Choice[] =>
    modelsOf(provider, modelsByProvider[provider.id])
      .filter((m) => modelIsAllowed(sys?.model_governance, provider.id, m.id))
      .map((m) => ({ provider, model: m, label: provider.id === PERSISTENT ? "Persistent" : formatModelLabel(m.id, m.name) }));
  const favoriteChoices = [...kept, ...favorites.filter((one) => !kept.some((old) => sameModel(old, one)))].flatMap((one): Choice[] => {
    const provider = offered.find((p) => p.id === one.provider_id);
    // One that was turned off or is gone for now keeps its star, and comes back with it.
    if (!provider || !modelIsAllowed(sys?.model_governance, provider.id, one.model)) return [];
    const found = choicesOf(provider).find((choice) => sameModel(routeOf(choice), one));
    if (found) return [found];
    if (modelsByProvider[provider.id]?.length) return [];
    return [{ provider, model: { id: one.model, name: one.model, reasoning_efforts: [] }, label: formatModelLabel(one.model) }];
  });
  const [viewedId, setViewedId] = useState(favoriteChoices.length > 0 ? FAVORITES : providerId);
  const views = [...(favoriteChoices.length > 0 ? [FAVORITES] : []), ...offered.map((p) => p.id)];
  const inFavorites = viewedId === FAVORITES && favoriteChoices.length > 0;
  const viewed = inFavorites ? undefined : (offered.find((p) => p.id === viewedId) ?? offered.find((p) => p.id === providerId) ?? offered[0]);
  /** Rows of more than one provider say whose they are. */
  const mixed = searching || inFavorites;
  const choices = !searching
    ? inFavorites
      ? favoriteChoices
      : viewed
        ? choicesOf(viewed)
        : []
    : offered.flatMap(choicesOf).filter(({ provider, model, label }) => {
        const text = `${label} ${model.id} ${nameOf(provider)}`.toLowerCase();
        return words.every((word) => text.includes(word));
      });

  // The row the keyboard is on. It starts on the model in use.
  const [at, setAt] = useState(() => Math.max(0, choices.findIndex(isCurrent)));
  const atRow = Math.min(at, choices.length - 1);
  const view = (id: string) => {
    const next = offered.find((p) => p.id === id);
    setViewedId(id);
    setKept(favorites);
    setAt(Math.max(0, (next ? choicesOf(next) : favoriteChoices.filter(isFavorite)).findIndex(isCurrent)));
  };
  /** What the last star did, until another row is looked at. */
  const [starred, setStarred] = useState("");
  const lookAt = (row: number) => {
    setAt(row);
    setStarred("");
  };
  const star = (choice: Choice) => {
    const add = !isFavorite(choice);
    setStarred(add ? `${choice.label} is a favorite now` : `${choice.label} is no longer a favorite`);
    setFavoriteModel(routeOf(choice), add).catch((e) => {
      setStarred("");
      onNotify?.(`The favorite could not be saved: ${errorText(e)}`);
    });
  };
  const moved = useRef(true);
  useLayoutEffect(() => {
    const list = boxRef.current?.querySelector<HTMLElement>("[role=grid]");
    const row = list?.querySelector("[data-at='true']");
    if (moved.current && list && row) showInList(list, row);
    moved.current = false;
  }, [atRow, viewedId]);

  const hasSpeed = Boolean(speedControl);
  const narrow = place.width < NARROW;
  // On a short screen the controls can leave only a few pixels for the
  // models. Use the available viewport instead of squeezing the list.
  useLayoutEffect(() => {
    const fit = () => {
      const anchor = boxRef.current?.parentElement;
      if (!anchor) return;
      const box = anchor.getBoundingClientRect();
      const scale = box.width / anchor.offsetWidth || 1; // the app's own zoom
      const column = (anchor.closest(".nb-stage-cq") ?? document.documentElement).getBoundingClientRect();
      const above = (box.top - 64 * scale) / scale;
      const beneath = (window.innerHeight - box.bottom) / scale - 20;
      const below = beneath > above && above < 410;
      const width = Math.min(700, column.width / scale - 20);
      const sheet = hasSpeed && Math.max(above, beneath) < 500;
      const height = sheet ? Math.min(620, window.innerHeight / scale - 28) : Math.max(208, Math.min(540, below ? beneath : above));
      setPlace({
        below,
        top: sheet ? (window.innerHeight / scale - height) / 2 - box.top / scale : undefined,
        width,
        height,
        left: Math.min(0, column.width / scale - 8 - width - (box.left - column.left) / scale),
      });
    };
    fit();
    const resize = new ResizeObserver(fit);
    const stage = boxRef.current?.closest(".nb-stage-cq");
    if (stage) resize.observe(stage);
    window.addEventListener("resize", fit);
    return () => { resize.disconnect(); window.removeEventListener("resize", fit); };
  }, [hasSpeed]);

  useLayoutEffect(() => {
    const list = boxRef.current?.querySelector<HTMLElement>("[data-provider-list]");
    const active = list?.querySelector('[aria-pressed="true"]');
    if (list && active) showInList(list, active);
  }, [viewedId, searching, narrow, place.height, hasSpeed]);

  const onKeyDown = (e: React.KeyboardEvent) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    const side = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (step && choices.length > 0) {
      moved.current = true;
      lookAt((atRow + step + choices.length) % choices.length);
    } else if (side && !query && views.length > 0) {
      moved.current = true;
      const now = views.indexOf(inFavorites ? FAVORITES : (viewed?.id ?? ""));
      view(views[(now + side + views.length) % views.length]);
    } else if (e.key === "Enter" && choices[atRow]) {
      if (e.altKey) star(choices[atRow]);
      else onChoose(choices[atRow]);
    } else {
      return;
    }
    e.preventDefault();
  };

  const offline = viewed?.id === LOCAL && sys?.cluster?.local_router_ok === false;
  const signedOut = !searching && !!viewed && signedIn[viewed.id] === false;
  const note = starred
    ? starred
    : searching
      ? `${choices.length} ${choices.length === 1 ? "match" : "matches"}`
      : inFavorites
        ? "The same on all your devices."
      : !viewed
        ? "Turn on a provider to choose its models"
      : signedOut
        ? `${nameOf(viewed)} is signed out.`
      : offline
        ? "Your machines can't be reached right now"
        : viewed.id === LOCAL
          ? "Free. Runs on your own machines where possible."
          : viewed.id === TRUSTED_ROUTER
            ? "Private. Providers can't keep your data."
            : viewed.id === PERSISTENT
              ? "Keeps working until the job is done, on your machines and TrustedRouter."
              : viewed.id === ORCHESTRATOR
                ? willUse
                  ? `Picks for you. Right now that's ${willUse}.`
                  : "Picks the model with the most room left."
                : hasOwnHarness(viewed)
                  ? `Runs in ${nameOf(viewed)}'s own harness, with NB tools.`
                  : `${nameOf(viewed)} answers, and NB Code does the work.`;

  const viewButton = (id: string, current: boolean, content: ReactNode) => (
    <button
      key={id}
      type="button"
      aria-pressed={current}
      data-model-provider={id}
      onClick={() => view(id)}
      className={`flex shrink-0 items-center gap-2 text-left transition-colors ${
        narrow ? "rounded-full border px-3 py-1.5" : "w-full rounded-lg px-2 py-1.5"
      } ${
        current
          ? "border-[var(--accent)]/40 bg-[var(--surface-active)] font-medium text-[var(--fg)]"
          : "border-[var(--border)] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
      }`}
    >
      {content}
    </button>
  );
  const favoritesButton = views[0] === FAVORITES && viewButton(FAVORITES, inFavorites, (
    <>
      <Star aria-hidden className="size-3.5 shrink-0 fill-current text-[var(--warning)]" />
      <span className="min-w-0 flex-1 truncate">Favorites</span>
    </>
  ));
  const providerButton = (p: ProviderInstanceConfig) => {
    const quota = p.id === ORCHESTRATOR ? null : quotaOf(sys, p.id);
    return viewButton(p.id, p === viewed, (
      <>
        <ProviderLogo provider={p} className="size-4" />
        <span className="flex min-w-0 flex-1 flex-col items-start gap-1">
          <span className="max-w-full truncate font-medium">{nameOf(p)}</span>
          {signedIn[p.id] === false ? <span className="text-xs text-[var(--warning)]">Signed out</span>
            : p.id === LOCAL && sys?.cluster?.local_router_ok === false ? <span className="text-xs">Offline</span>
            : quota && <Allowance quota={quota} provider={p.id} />}
        </span>
      </>
    ));
  };

  return (
    <div
      ref={boxRef}
      role="dialog"
      aria-label="Choose a model"
      data-model-picker-dialog="true"
      style={{ height: place.height, left: place.left, width: place.width, top: place.top }}
      className={`nb-model-dialog nb-pop nb-glass-popover absolute z-40 flex flex-col rounded-2xl text-[13px] text-[var(--fg)] ${
        place.top !== undefined ? "" : place.below ? "top-[calc(100%+10px)]" : "bottom-[calc(100%+10px)]"
      }`}
    >
      <label className="flex shrink-0 items-center gap-2 border-b border-[var(--border)] px-3.5 py-3">
        <Search className="size-3.5 shrink-0 text-[var(--fg-subtle)]" />
        <input
          ref={(el) => {
            // A touch keyboard would cover the list, so there it waits for a tap.
            if (el && !el.dataset.met && !window.matchMedia("(hover: none)").matches) el.focus({ preventScroll: true });
            if (el) el.dataset.met = "true";
          }}
          role="combobox"
          aria-label="Search all models"
          aria-expanded="true"
          aria-haspopup="grid"
          aria-controls="nb-model-list"
          aria-activedescendant={choices[atRow] ? `nb-model-${atRow}` : undefined}
          placeholder="Search models and providers"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            lookAt(0);
          }}
          onKeyDown={onKeyDown}
          className="min-w-0 flex-1 bg-transparent text-[13px] placeholder:text-[var(--fg-subtle)] focus:outline-none"
        />
      </label>

      <div className={`flex min-h-0 flex-1 ${narrow ? "flex-col" : ""}`}>
        {!searching &&
          (narrow ? (
            <div data-provider-list className="nb-no-scrollbar flex shrink-0 gap-1.5 overflow-x-auto border-b border-[var(--border)] p-2">
              {favoritesButton}
              {offered.map(providerButton)}
            </div>
          ) : (
            <div data-provider-list className="w-[33%] min-w-44 max-w-60 shrink-0 space-y-2 overflow-y-auto border-r border-[var(--border)] p-1.5">
              {favoritesButton}
              {(Object.keys(FAMILIES) as Family[]).map((id) => {
                const members = offered.filter((p) => familyOf(p) === id);
                return (
                  members.length > 0 && (
                    <section key={id}>
                      <h3 className="px-2.5 py-1.5 text-xs font-semibold text-[var(--fg-muted)]">{FAMILIES[id]}</h3>
                      {members.map(providerButton)}
                    </section>
                  )
                );
              })}
            </div>
          ))}
        <div key={searching ? "search" : (viewed?.id ?? FAVORITES)} id="nb-model-list" role="grid" aria-label="Models" className="min-h-0 min-w-0 flex-1 overflow-y-auto p-1.5">
          {choices.length === 0 && (
            <p className="p-3 text-[var(--fg-muted)]">{searching ? `Nothing matches "${query.trim()}"` : "No models to show"}</p>
          )}
          {choices.map((choice, i) => {
            const { provider, model: m, label } = choice;
            const current = isCurrent(choice);
            // Models that come with what is left of their own, such as the orchestrator's, keep that.
            const quota = provider.id === ORCHESTRATOR || m.remaining_percent != null ? null : quotaOf(sys, provider.id, m.id);
            // For a hub it is the most that one subscription has, which is not what all of them have.
            const hub = m.provider_id ? sys?.cluster?.pools.find((pool) => pool.pool === m.provider_id) : undefined;
            const own = totalOf(hub?.subscriptions)?.left ?? m.remaining_percent;
            const favorite = isFavorite(choice);
            const trained = ownModel(m.id);
            const limit = replyLimit(sys?.model_governance, provider.id, m.id);
            const facts = [
              mixed && signedIn[provider.id] === false && "Signed out",
              m.supports_audio ? "Audio" : m.supports_vision === false && "Text only",
              limit && `Up to ${formatTokenBudget(limit)}`,
              m.context_window && provider.id !== ORCHESTRATOR ? `${windowLabel(m.context_window)} context` : null,
            ].filter(Boolean);
            const hint = [mixed ? nameOf(provider) : provider.id === LOCAL ? localModelRoleHint(m.id) : null, ...facts, quota?.resets].filter(Boolean).join(" · ");
            return (
              <div
                key={`${provider.id}:${m.id}`}
                id={`nb-model-${i}`}
                role="row"
                aria-selected={current}
                data-at={i === atRow}
                data-model-row={m.id}
                onMouseMove={() => i !== atRow && lookAt(i)}
                className={`group/row flex items-center rounded-lg pr-1 hover:bg-[var(--surface-hover)] ${i === atRow ? "not-touch:bg-[var(--surface-hover)]" : ""}`}
              >
                <div role="gridcell" className="min-w-0 flex-1">
                  <button
                    type="button"
                    tabIndex={-1}
                    title={m.id}
                    data-model-option={m.id}
                    onClick={() => onChoose(choice)}
                    className="flex w-full items-center gap-2.5 rounded-lg py-2 pr-1.5 pl-2.5 text-left"
                  >
                    <ModelIcon model={m.id} provider={provider} className="size-4" />
                    <span className="min-w-0 flex-1">
                      <span className="flex min-w-0 items-center gap-1.5">
                        <span className={`min-w-0 font-medium [overflow-wrap:anywhere] ${current ? "text-[var(--accent)]" : ""}`}>{label}</span>
                        {trained && <OwnBadge own={trained} />}
                      </span>
                      {hint && <span className="mt-0.5 block text-xs leading-snug text-[var(--fg-muted)] [overflow-wrap:anywhere]">{hint}</span>}
                      {!!m.speeds?.length && (
                        <span className="mt-1 flex items-center gap-1 text-xs text-[var(--fg-muted)]">
                          <Zap aria-label="Has faster speeds" className="size-3 shrink-0 text-[var(--accent)]" />
                          <span className="[overflow-wrap:anywhere]">{m.speeds.map(one => one.name).join(" · ")}</span>
                        </span>
                      )}
                    </span>
                    {quota && <Allowance model={m.id} quota={quota} />}
                    {own != null && <Allowance model={m.id} quota={{
                      text: `${Math.round(own)}% left`, remaining: own, resets: "",
                      title: "Remaining quota", tone: m.status === "exhausted" ? "bad" : own <= 15 ? "warn" : "quiet",
                    }} />}
                    <Check className={`size-3.5 shrink-0 text-[var(--accent)] ${current ? "" : "invisible"}`} />
                  </button>
                </div>
                <div role="gridcell" className="shrink-0">
                  <button
                    type="button"
                    // One stop for the Tab key: the row the arrow keys are on.
                    tabIndex={i === atRow ? 0 : -1}
                    aria-pressed={favorite}
                    aria-label={`Favorite: ${label}`}
                    aria-keyshortcuts={i === atRow ? "Alt+Enter" : undefined}
                    title={`${favorite ? "Remove from favorites" : "Add to favorites"} (${keysHere(STAR_KEYS)})`}
                    data-model-star={m.id}
                    // The search box keeps the focus, and with it the arrow keys.
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => star(choice)}
                    className={`grid size-7 place-items-center rounded-md transition-colors hover:bg-[var(--surface-active)] touch:size-10 ${
                      favorite ? "text-[var(--warning)]" : "text-[var(--fg-subtle)] opacity-45 group-hover/row:opacity-100 hover:text-[var(--fg)] focus-visible:opacity-100"
                    }`}
                  >
                    <Star aria-hidden className={`size-3.5 ${favorite ? "fill-current" : ""}`} />
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      </div>

      {speedControl && (
        <div data-model-speed>
          <div className="flex min-w-0 items-center gap-1.5">
            <Zap size={14} aria-hidden className="shrink-0 text-[var(--accent)]" />
            <span className="text-[13px] font-semibold">Speed</span>
            <span className="truncate text-xs text-[var(--fg-muted)]" title={activeModel}>{activeModel}</span>
          </div>
          {speedControl}
        </div>
      )}
      <div data-model-controls role="group" aria-label="Current model settings">
        <span className="min-w-0 flex-1 truncate text-xs font-medium text-[var(--fg-muted)]" title={activeModel}>{speedControl ? "Thread settings" : `Using ${activeModel}`}</span>
        {controls}
      </div>
      <footer className="flex shrink-0 items-center gap-3 px-3.5 pb-1.5 text-xs text-[var(--fg-muted)]">
        <span className="min-w-0 flex-1" aria-live="polite">
          {note}
        </span>
        {onManage && (
          <button type="button" onClick={signedOut ? () => openAgents(viewed.id) : onManage} className="shrink-0 rounded-md px-2 py-1.5 font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)]">
            {signedOut ? "Sign in" : "Manage"}
          </button>
        )}
      </footer>
    </div>
  );
}
