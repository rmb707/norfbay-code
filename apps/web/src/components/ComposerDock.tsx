import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { AlertTriangle, Archive, ArrowDown, ArrowRight, ArrowUp, Bot, Brain, ChevronRight, Clock3, Cloud, Columns2, FileDiff, Folder, Gauge, GitBranch, Hammer, HelpCircle, Lasso, ListChecks, Loader2, Lock, MessageSquarePlus, Mic, Navigation2, Paperclip, ScrollText, ShieldCheck, ShieldOff, Sparkles, Square, SquareSlash, Target, WrapText, X } from "lucide-react";
import { api } from "../api";
import { DraftChips } from "../composer/DraftChips";
import { rememberPrompt } from "../composer/drafts";
import { goalCommand } from "../composer/goal";
import { MentionLayer } from "../composer/MentionLayer";
import type { SettingsSection } from "./SettingsModal";
import { EnvironmentPicker, environmentName, type Environment } from "./EnvironmentPicker";
import type { MentionThread } from "../composer/mentions";
import { hasContent, toDraft, toMessage } from "../composer/message";
import { calledIn, commandOf, isOffered, setCommandNames, useCrew } from "../crew/crew";
import { PickList, usePicks } from "../composer/PickList";
import { activeSlash as slashAt, hasSecret, redactSecrets } from "../composer/text";
import { applyEdit, editForKey } from "../composer/typing";
import { finishDictation, startDictation, useCanDictate, useDictateKey, useDictation } from "../composer/dictation";
import { DictationBar, KeptRecording } from "../composer/DictationBar";
import { RikuMaterializeOverlay } from "../composer/RikuVoiceCanvas";
import { addToDraft, useDraft } from "../composer/useDraft";
import { filesIn, typingElsewhere, useFileDrop } from "../composer/useFileDrop";
import { useMentions } from "../composer/useMentions";
import { useRecall } from "../composer/useRecall";
import { useSavedPrompts } from "../composer/useSavedPrompts";
import { useStash, type Notify } from "../composer/useStash";
import { runsLocally, windowChoice, windowLabel, windowSizes } from "../contextWindows";
import { effortIsAllowed, replyLimit } from "../modelChoices";
import { getNativeEffortOptions, resolveEffortForModel } from "../modelEfforts";
import { sanitizeModelId } from "../modelLabels";
import { KEYS } from "../shortcuts";
import { openShowAndTell, shortcutText, useShowAndTell } from "../show/showAndTell";
import { keyHints, useShortcuts } from "../keyboard/keys";
import { usePhone } from "../hooks/usePhone";
import { useRowFit } from "../hooks/useRowFit";
import { QuestionPart } from "../composer/QuestionPart";
import { useQuestion, type OpenQuestion } from "../composer/useQuestion";
import { BtwSideCard, type BtwSideItem } from "./BtwSideCard";
import { ComposerMoreMenu, speedItem, type MoreItem } from "./ComposerMoreMenu";
import { useAgentCommands, useCustomAgents } from "../codingAgents";
import { ModeMenu, modeChoices } from "./ModeMenu";
import { IntegrationsPopover } from "./IntegrationsPopover";
import { ModelPicker } from "./ModelPicker";
import { HeldElsewhere, SandboxMenu, sandboxChoices, sandboxLabel } from "./SandboxMenu";
import { SendMenu } from "./SendMenu";
import {
  SlashCommandPalette,
  type SlashCommandEntry,
  type SlashSelectionItem,
  type TailoredSkillEntry,
} from "./SlashCommandPalette";
import { formatTokenBudget, REPLY_LIMITS } from "./TokenBudgetControl";
import { LineCounts } from "./LineCounts";
import { Tooltip } from "./Tooltip";
import { UsageHorizonBar } from "./UsageHorizonBar";
import type {
  AutonomyPolicy,
  DiscoveredModel,
  ProviderInstanceConfig,
  QueuedThought,
  SandboxMode,
  SandboxStatus,
  SystemStatusPayload,
  ThreadUsageTotals,
  TimelineItem,
  TurnMode,
} from "../types";

export interface ComposerContextStats {
  /** What the model's latest call held, or 0 until one has been measured. */
  tokensUsed: number;
  /** The part of `tokensUsed` that is instructions and notes rather than conversation. */
  instructionTokens: number;
  /** The part of `tokensUsed` the provider read from its cache. */
  cachedTokens: number;
  /** How much fits before older messages are summed up, or else the model's whole window. */
  contextWindow: number;
  /** The model's whole window, when older messages are summed up well before it is full. */
  largerWindow?: number;
  /** The model menu has a larger context than the one in use. */
  offersMore: boolean;
  /** The agent makes room by itself. For other models NB Code does. */
  makesOwnRoom: boolean;
  /** The agent has replied and never says how full it is. */
  keepsSizeToItself: boolean;
}

export interface ComposerDiffStats {
  additions: number;
  deletions: number;
  filesChanged: number;
  branch?: string;
}

/** Longer pastes than this become a chip. */
const LONG_PASTE = { lines: 14, characters: 1400 };
/** Longer ones are a file, which the agent reads when it needs to instead of carrying all of it along. */
const FILE_PASTE_BYTES = 30 * 1024;

/** Nobody can see a button change and press it this fast. */
const JUST_CHANGED_MS = 350;

const BOX_TEXT = "px-4 py-3.5 text-[14.5px] leading-[1.45]";

const BUILTIN_BTW_COMMAND: SlashCommandEntry = {
  name: "btw",
  description: "Ask a side question while the agent keeps working",
  hint: "<question>",
  category: "harness",
};

function withBtwCommand(commands: SlashCommandEntry[]): SlashCommandEntry[] {
  const existing = commands.find((c) => c.name.toLowerCase() === "btw");
  const rest = commands.filter((c) => c.name.toLowerCase() !== "btw");
  const btwEntry: SlashCommandEntry = existing
    ? {
        ...BUILTIN_BTW_COMMAND,
        ...existing,
        hint: existing.hint || BUILTIN_BTW_COMMAND.hint,
        category: existing.category || BUILTIN_BTW_COMMAND.category,
      }
    : BUILTIN_BTW_COMMAND;
  return [btwEntry, ...rest];
}

const WORKSPACE_MODES = [
  { mode: "local", label: "This folder", hint: "Works directly in the project folder", icon: Folder },
  { mode: "worktree", label: "Separate copy", hint: "Works on its own Git branch and folder, so your files stay as they are", icon: GitBranch },
  { mode: "boat", label: "Boat", hint: "A rented machine does the work in a separate copy, so builds and tests don't slow this computer", icon: Cloud },
] as const;
export type WorkspaceMode = (typeof WORKSPACE_MODES)[number]["mode"];
const IN_FOLDER: Environment = { kind: "local" };

const SEND_MODES = {
  send: { label: "Send", get hint() { return keyHints([KEYS.queue, "to queue it"], [KEYS.subagent, "to give it to an agent"]); }, icon: ArrowUp },
  steer: { label: "Steer", get hint() { return `Reaches the running turn now. ${keyHints([KEYS.queue, "queues it instead."])}`; }, icon: Navigation2 },
  queue: { label: "Put it back in the queue", hint: "Goes out when this reply ends", icon: Clock3 },
  answer: { label: "Send the answer", hint: "The agent is waiting for it", icon: ArrowUp },
  next: { label: "Next question", hint: "The answers are sent together", icon: ArrowRight },
  agent: { label: "Call in", hint: "Works next to this thread and answers here", icon: ArrowUp },
  side: { label: "Ask on the side", hint: "Answered separately, without interrupting the running turn", icon: MessageSquarePlus },
} as const;

export function policyName(policy: AutonomyPolicy): string {
  return policy === "full_bypass" ? "Unsupervised" : policy === "auto_bounded" ? "Within limits" : "Supervised";
}

type SendAs = "send" | "steer" | "queue" | "subagent" | "stop" | "compare" | "build";

interface ArmedSlashToken {
  kind: "command" | "skill";
  name: string;
  readOnly: boolean;
  isBtw: boolean;
  description: string;
}

const OPTION_ON =
  "inline-flex h-7 shrink-0 items-center gap-1.5 rounded-lg bg-[var(--accent-soft)] px-2 text-[11.5px] font-medium text-[var(--accent)] transition hover:brightness-110 active:scale-95";

/** Key hints are noise on a phone or tablet. */
const HAS_KEYBOARD = !window.matchMedia("(hover: none)").matches;

function placeCaret(el: HTMLTextAreaElement | null) {
  el?.focus({ preventScroll: true });
  el?.setSelectionRange(el.value.length, el.value.length);
}

export function ReviewChanges({ diffStats, onOpenDiff }: { diffStats: ComposerDiffStats; onOpenDiff?: () => void }) {
  return (
    <Tooltip label="See what changed" hint={diffStats.branch ? `On ${diffStats.branch}` : undefined} side="top">
      <button
        type="button"
        data-composer-diff-strip="true"
        onClick={onOpenDiff}
        className="nb-reveal nb-glass-chip group inline-flex items-center gap-2 rounded-full px-2.5 py-1 tabular-nums text-[10.5px] text-[var(--fg-muted)] transition-all duration-150 hover:text-[var(--fg)] active:scale-[0.98]"
      >
        <FileDiff className="size-3 shrink-0 text-[var(--fg-subtle)] transition-colors group-hover:text-[var(--accent)]" />
        <span>
          {diffStats.filesChanged.toLocaleString()} {diffStats.filesChanged === 1 ? "file" : "files"}
        </span>
        <LineCounts added={diffStats.additions} removed={diffStats.deletions} className="font-medium" />
        <span className="inline-flex items-center gap-0.5 text-[10px] text-[var(--fg-subtle)] transition-colors group-hover:text-[var(--fg)]">
          <span>Review</span>
          <ChevronRight className="size-2.5 transition-transform duration-150 group-hover:translate-x-0.5" />
        </span>
      </button>
    </Tooltip>
  );
}

export const ComposerDock = memo(function ComposerDock({
  threadKey,
  projectId,
  projectTitle,
  workspaceRoot,
  isMasterView,
  streaming,
  queuedThoughts,
  timeline,
  providers,
  modelsByProvider,
  sys,
  providerId,
  model,
  effort,
  speed,
  mode = "build",
  agentMode = "",
  onModeChange,
  planReady = false,
  onStartBuilding,
  contextWindowOverride,
  onContextWindowChange,
  contextStats,
  diffStats,
  onOpenDiff,
  onRolloverEpoch,
  onNewThread,
  onCompact,
  onCancelCompact,
  compacting,
  compactPending,
  onToggleAutoCompact,
  between,
  threadUsage,
  onScrollTimelinePage,
  onOpenProviders,
  onEnsureModels,
  onRouteChange,
  onMaxTokensChange,
  onSubmit,
  onSteer,
  onQueue,
  onStop,
  onDispatchSubagent,
  onEditQueued,
  onStopAndSend,
  onCompare,
  onListThreads,
  policy = "propose",
  onPolicyChange,
  projectSandboxMode = "off",
  threadSandboxOverride = null,
  sandboxStatus = null,
  sandboxPorts = [],
  onProjectSandboxChange,
  worksIn,
  onThreadSandboxChange,
  onSandboxPortsChange,
  needsInput = false,
  onDismissNeedsInput,
  showJumpBottom = false,
  onJumpBottom,
  onNotify,
  onShowAgents,
  onOpenSettings,
  floating = false,
  centered = false,
  onBtw,
  environment = IN_FOLDER,
  onWorkspaceModeChange,
  onEnvironmentChange,
  canToggleWorktree = false,
  canRent = false,
  btwItems,
  onDismissBtw,
  onDismissAllBtw,
  suggestion = null,
  question,
  above,
}: {
  threadKey?: string | null;
  projectId: string;
  projectTitle: string;
  workspaceRoot?: string;
  isMasterView: boolean;
  streaming: boolean;
  queuedThoughts: QueuedThought[];
  /** The part of this thread that is loaded. */
  timeline: TimelineItem[];
  providers: ProviderInstanceConfig[];
  modelsByProvider: Record<string, DiscoveredModel[]>;
  sys: SystemStatusPayload | null;
  providerId: string;
  model: string;
  effort: string;
  speed?: string;
  mode?: TurnMode;
  /** One of the modes only the agent has. */
  agentMode?: string;
  onModeChange?: (mode: TurnMode, agentMode: string) => void;
  /** The agent's last reply is a plan that waits for a go-ahead. */
  planReady?: boolean;
  onStartBuilding?: (note: string) => void;
  contextWindowOverride?: number | null;
  onContextWindowChange?: (contextWindow: number | null) => void;
  contextStats?: ComposerContextStats | null;
  diffStats?: ComposerDiffStats | null;
  onOpenDiff?: () => void;
  onRolloverEpoch?: () => void;
  onNewThread?: () => void;
  /** Summarise older messages. Missing when there is no thread yet. */
  onCompact?: () => void;
  onCancelCompact?: () => void;
  compacting?: boolean;
  compactPending?: boolean;
  onToggleAutoCompact?: (on: boolean) => void;
  /** It waits or sums up older messages until its next reply. */
  between?: boolean;
  threadUsage?: ThreadUsageTotals | null;
  onScrollTimelinePage?: (dir: -1 | 1) => void;
  onOpenProviders?: () => void;
  onEnsureModels: (pid: string, describe?: string) => void;
  onRouteChange: (p: string, m: string, e: string, speed?: string) => void;
  onMaxTokensChange?: (pid: string, mid: string, nextTokens: number | null) => void;
  onSubmit: (text: string) => Promise<void> | void;
  onSteer?: (text: string) => Promise<void> | void;
  onQueue?: (text: string) => Promise<void> | void;
  onStop?: () => Promise<void> | void;
  onDispatchSubagent?: (text: string) => Promise<void> | void;
  onEditQueued: (message: QueuedThought) => void;
  /** Stop the turn, then send this text (or the queued messages when it is empty). */
  onStopAndSend?: (text: string) => Promise<void> | void;
  /** Send this text to several models. The draft is cleared through `onSent`. */
  onCompare?: (text: string, onSent: () => void) => void;
  /** The threads a message can point to. */
  onListThreads: () => MentionThread[];
  policy?: AutonomyPolicy;
  onPolicyChange?: (p: AutonomyPolicy) => void;
  projectSandboxMode?: SandboxMode;
  threadSandboxOverride?: SandboxMode | null;
  sandboxStatus?: SandboxStatus | null;
  onProjectSandboxChange?: (mode: SandboxMode) => void;
  /** Where the chat works, when that isn't on this computer. */
  worksIn?: string;
  onThreadSandboxChange?: (mode: SandboxMode | null) => void;
  sandboxPorts?: number[];
  onSandboxPortsChange?: (ports: number[]) => void;
  needsInput?: boolean;
  onDismissNeedsInput?: () => void;
  showJumpBottom?: boolean;
  onJumpBottom?: () => void;
  onNotify: Notify;
  /** Shows everyone who can be called. */
  onShowAgents: () => void;
  onOpenSettings: (section: SettingsSection, setting?: string) => void;
  floating?: boolean;
  centered?: boolean;
  onBtw?: (question: string) => void | Promise<void>;
  environment?: Environment;
  onWorkspaceModeChange?: (mode: WorkspaceMode) => void;
  onEnvironmentChange?: (place: Environment) => Promise<void>;
  canToggleWorktree?: boolean;
  /** Whether machines can be rented on Boat. */
  canRent?: boolean;
  btwItems?: BtwSideItem[];
  onDismissBtw?: (id: string) => void;
  onDismissAllBtw?: () => void;
  /** A likely next message, shown in the empty box until something is typed. */
  suggestion?: string | null;
  /** What the agent asks. It is answered in this box. */
  question?: OpenQuestion | null;
  /** What this thread keeps in sight right above the box. */
  above?: ReactNode;
}) {
  useShortcuts();
  const effectiveKey = threadKey || `proj:${workspaceRoot || projectTitle}`;
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const composerWrapRef = useRef<HTMLDivElement>(null);
  const phone = usePhone() && !centered;
  const [showControls, setShowControls] = useState(false);
  const toolbarRef = useRowFit<HTMLDivElement>();
  const fileInputRef = useRef<HTMLInputElement>(null);
  /** How to send once the last upload finishes, when the person didn't want to wait for it. */
  const [sendWhenReady, setSendWhenReady] = useState<SendAs | null>(null);
  /** Gives the box the keyboard at once, so that no key is lost. New text puts the caret at its end by itself. */
  const focusBox = useCallback(() => placeCaret(textareaRef.current), []);
  const { draft, put, change, setText, clear, attachFiles, attachPaths, detach, addSnippet } = useDraft(effectiveKey, {
    onNotify,
    onAdded: focusBox,
    onUploadFailed: () => setSendWhenReady(null),
  });
  const { text, attachments, snippets } = draft;
  const uploading = attachments.some((a) => a.uploading);
  const dragging = useFileDrop(attachFiles, attachPaths, () =>
    onNotify("A browser doesn't say where a folder is. Type @ and its name to point to a folder of this project."),
  );
  const canDictate = useCanDictate();
  const dictation = useDictation();
  const speaking = "since" in dictation;
  const dictate = () => (speaking ? finishDictation() : void startDictation(effectiveKey, onNotify));
  useDictateKey(canDictate, dictate);
  const [secretWarningDismissed, setSecretWarningDismissed] = useState(false);
  const [caret, setCaret] = useState(0);
  /** Set by the keys that paste as text, for the paste that follows. */
  const pasteAsText = useRef(false);

  const [slashDismissedStart, setSlashDismissedStart] = useState<number | null>(null);
  const [slashManualOpen, setSlashManualOpen] = useState(false);
  const [slashIdx, setSlashIdx] = useState(0);
  const [ownCommands, setSlashCommands] = useState<SlashCommandEntry[]>(() => [BUILTIN_BTW_COMMAND]);
  const [slashSkills, setSlashSkills] = useState<TailoredSkillEntry[]>([]);
  const [skillsLoading, setSkillsLoading] = useState(false);
  const visibleSlashItemsRef = useRef<SlashSelectionItem[]>([]);

  // A different thread: start from its own draft, with nothing left open from the last one.
  useEffect(() => {
    const el = textareaRef.current;
    setCaret(el?.value.length ?? 0);
    setSecretWarningDismissed(false);
    setSlashManualOpen(false);
    setSlashDismissedStart(null);
    setSendWhenReady(null);
    // On a touch screen, focusing would open the keyboard over the thread.
    if (window.matchMedia("(pointer: coarse)").matches) return;
    const frame = requestAnimationFrame(() => {
      if (!typingElsewhere(document.activeElement, el)) placeCaret(el);
    });
    return () => cancelAnimationFrame(frame);
  }, [effectiveKey]);

  // Typing or pasting files while reading the thread goes to the message box.
  useEffect(() => {
    const elsewhere = (target: EventTarget | null) =>
      typingElsewhere(target, textareaRef.current) ||
      typingElsewhere(document.activeElement, textareaRef.current) ||
      Boolean(document.querySelector("[role='dialog']"));
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || e.defaultPrevented) return;
      if (e.key.length === 1 && e.key !== " " && !elsewhere(e.target)) textareaRef.current?.focus();
    };
    const onPaste = (e: ClipboardEvent) => {
      if (e.defaultPrevented || elsewhere(e.target)) return;
      const files = filesIn(e.clipboardData);
      if (files.length === 0) return;
      e.preventDefault();
      textareaRef.current?.focus();
      void attachFiles(files);
    };
    // From the desktop app's menu, where ⇧⌘V is not a paste of its own.
    const onPasteText = (e: Event) => {
      if (!elsewhere(null)) textareaRef.current?.focus();
      document.execCommand("insertText", false, (e as CustomEvent<{ text: string }>).detail.text);
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("paste", onPaste);
    window.addEventListener("nb-paste-text", onPasteText);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("paste", onPaste);
      window.removeEventListener("nb-paste-text", onPasteText);
    };
  }, [attachFiles]);

  const [promptsChanged, setPromptsChanged] = useState(0);
  const prompts = useSavedPrompts({ notify: onNotify, onChanged: () => setPromptsChanged((n) => n + 1) });
  const recall = useRecall({ threadId: threadKey && !threadKey.startsWith("proj:") ? threadKey : null, timeline, draft, put });
  const mentions = useMentions({
    draft,
    // Going through earlier messages opens no list, whatever they end with.
    caret: recall.place > 0 ? 0 : caret,
    context: { projectId, root: workspaceRoot, threads: onListThreads, providers, modelsByProvider, governance: sys?.model_governance },
    change,
    box: textareaRef,
  });
  const mentionPicks = mentions.picks.map((pick) => (pick.prompt?.own ? { ...pick, onRemove: () => (mentions.drop(pick.key), prompts.remove(pick.prompt!)) } : pick));
  const mentionKeys = usePicks(mentionPicks, mentions.pick, mentions.close);
  const stash = useStash({ draftKey: effectiveKey, draft, put, clear, focus: focusBox, notify: onNotify });
  const stashKeys = usePicks(stash.picks, ({ item }) => void stash.bringBack(item), stash.close);

  useEffect(() => {
    let alive = true;
    setSkillsLoading(true);
    void api
      .skillsCatalog(workspaceRoot)
      .then((res) => {
        if (!alive) return;
        const [commands, skills] = [withBtwCommand(res.commands ?? []), res.skills ?? []];
        setCommandNames([...commands, ...skills].map(({ name }) => name));
        setSlashCommands(commands);
        setSlashSkills(skills);
      })
      .catch(() => {
        if (!alive) return;
        setSlashCommands((prev) => withBtwCommand(prev));
      })
      .finally(() => {
        if (alive) setSkillsLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [workspaceRoot, promptsChanged]);

  const activeSlash = useMemo(() => slashAt(text, caret), [text, caret]);
  const slashQuery = activeSlash ? activeSlash.query : "";
  const slashOpen =
    slashManualOpen ||
    (Boolean(activeSlash) && slashDismissedStart !== activeSlash?.start && !mentions.isOpen && recall.place === 0);

  const chosen = providers.find((p) => p.id === providerId);
  const agentCommands = useAgentCommands(chosen, slashOpen);
  const crew = useCrew();
  const slashAgents = useMemo(() => crew.filter((member) => isOffered(member, projectId)), [crew, projectId]);
  const called = calledIn(text);
  const slashCommands = useMemo<SlashCommandEntry[]>(() => {
    // A name that NB Code uses itself never reaches the coding agent.
    const own = new Set([...ownCommands, ...slashSkills, ...slashAgents].map((c) => c.name.toLowerCase()));
    return [...ownCommands, ...agentCommands.filter((c) => !own.has(c.name.toLowerCase())).map((c) => ({ ...c, agent: chosen?.display_name }))];
  }, [ownCommands, slashSkills, slashAgents, agentCommands, chosen?.display_name]);

  const isBtwDraft = /^\/btw(?:\s|$)/i.test(text.trim());
  const btwHasQuestion =
    isBtwDraft && (/^\/btw\s+\S/i.test(text.trim()) || snippets.length > 0 || attachments.length > 0 || draft.comments.length > 0 || draft.quotes.some((q) => q.note.trim()));

  // Detect armed slash commands & skills anywhere in the draft (leading or mid-prompt)
  const armedSlashes = useMemo<ArmedSlashToken[]>(() => {
    const results: ArmedSlashToken[] = [];
    const seen = new Set<string>();
    const re = /(?:^|\s)\/([a-zA-Z0-9_-]+)(?=\s|$)/g;
    let m: RegExpExecArray | null;
    while ((m = re.exec(text)) !== null) {
      const rawToken = m[1];
      if (!rawToken) continue;
      const token = rawToken.toLowerCase();
      const slashOffset = m[0].indexOf("/");
      const matchStart = m.index + slashOffset;
      const matchEnd = matchStart + 1 + rawToken.length;
      if (activeSlash && slashOpen && matchStart === activeSlash.start && matchEnd === activeSlash.end) {
        continue;
      }
      // Whoever is called shows that better.
      if (seen.has(token) || token === "spawn") continue;
      const cmd = slashCommands.find((c) => c.name.toLowerCase() === token);
      if (cmd) {
        seen.add(token);
        results.push({
          kind: "command",
          name: cmd.name,
          readOnly: Boolean(cmd.readOnly),
          isBtw: token === "btw",
          description: cmd.description,
        });
        continue;
      }
      const sk = slashSkills.find((s) => s.name.toLowerCase() === token);
      if (sk) {
        seen.add(token);
        results.push({
          kind: "skill",
          name: sk.name,
          readOnly: false,
          isBtw: false,
          description: sk.description,
        });
      }
    }
    return results;
  }, [text, slashCommands, slashSkills, activeSlash, slashOpen]);

  const removeArmedSlash = useCallback((tokenName: string) => {
    change(({ text: cur }) => {
      const escaped = tokenName.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      const re = new RegExp(`(^|\\s)\\/${escaped}[ \\t]*(?=\\s|$)`, "i");
      const next = cur.replace(re, (full, leading: string, offset: number) => {
        if (offset + full.length === cur.length && leading === " ") return "";
        return leading;
      });
      setCaret(Math.min(next.length, textareaRef.current?.selectionStart ?? next.length));
      return { text: next };
    });
    textareaRef.current?.focus();
  }, [change]);

  const closeSlash = () => {
    setSlashManualOpen(false);
    setSlashDismissedStart(activeSlash ? activeSlash.start : -1);
  };
  const closeLists = useRef(() => {});
  closeLists.current = () => {
    if (slashOpen) closeSlash();
    if (mentions.isOpen) mentions.close();
    stash.close();
  };
  const listOpen = slashOpen || mentions.isOpen || stash.isOpen;
  useEffect(() => {
    if (!listOpen) return;
    const onDown = (e: MouseEvent) => {
      if (!composerWrapRef.current?.contains(e.target as Node)) closeLists.current();
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [listOpen]);

  // Commands that act on the conversation itself instead of being sent to the model.
  const contextCommand = useCallback(
    (name: string): (() => void) | undefined => {
      if (name === "compact") {
        return () => {
          if (onCompact) onCompact();
          else onNotify("Nothing to compact yet");
        };
      }
      if (name === "agents") return onShowAgents;
      if (name === "compare") return onCompare && (() => onCompare("", () => {}));
      if (name === "mcp") return () => onOpenSettings("connectors");
      if (name === "skills") return () => onOpenSettings("skills");
      return name === "clear" ? (onRolloverEpoch ?? onNewThread) : undefined;
    },
    [onCompact, onCompare, onNewThread, onNotify, onOpenSettings, onRolloverEpoch, onShowAgents],
  );

  const handleSelectSlashItem = useCallback(
    (item: SlashSelectionItem) => {
      setSlashManualOpen(false);
      setSlashDismissedStart(null);
      setSlashIdx(0);

      const el = textareaRef.current;
      const [start, end] = activeSlash ? [activeSlash.start, activeSlash.end] : [el?.selectionStart ?? text.length, el?.selectionStart ?? text.length];
      const [before, after] = [text.slice(0, start), text.slice(end)];
      const builtin = item.kind === "command" ? contextCommand(item.entry.name) : undefined;
      if (builtin && !hasContent({ ...draft, text: before + after })) {
        clear();
        setCaret(0);
        builtin();
        el?.focus();
        return;
      }
      if (!el) return;
      const inserted = `${/\S$/.test(before) ? " " : ""}${item.kind === "agent" ? commandOf(item.entry) : `/${item.entry.name}`}`;
      applyEdit(el, { start, end, text: after.startsWith(" ") ? inserted : `${inserted} `, select: start + inserted.length + 1 });
    },
    [activeSlash, clear, contextCommand, draft, text],
  );

  // The box grows with its text, and wraps again when a panel opens beside it.
  const resize = useCallback(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    const height = phone && !el.value ? 0 : el.scrollHeight;
    el.style.height = `${Math.min(180, Math.max(46, height))}px`;
  }, [phone]);
  useLayoutEffect(resize, [text, resize]);
  useEffect(() => {
    let width = 0;
    const observer = new ResizeObserver(([entry]) => {
      if (entry.contentRect.width === width) return;
      width = entry.contentRect.width;
      resize();
    });
    observer.observe(textareaRef.current!);
    return () => observer.disconnect();
  }, [resize]);

  const secretFound = useMemo(
    () => !secretWarningDismissed && (hasSecret(text) || snippets.some((s) => hasSecret(s.content))),
    [text, snippets, secretWarningDismissed],
  );
  const draftEmpty = !text && snippets.length === 0;
  useEffect(() => {
    if (draftEmpty) setSecretWarningDismissed(false);
  }, [draftEmpty]);

  const clearDraft = useCallback(() => {
    rememberPrompt(text);
    clear();
    setCaret(0);
    setSlashManualOpen(false);
    setSlashDismissedStart(null);
  }, [clear, text]);

  const asked = useQuestion(question, {
    draftKey: effectiveKey,
    message: toMessage(draft),
    put,
    clear: clearDraft,
  });
  const askedRef = useRef(asked);
  askedRef.current = asked;
  const askedKey = asked && question ? `${question.key}:${asked.at}` : null;
  useEffect(() => {
    const box = textareaRef.current;
    if (askedKey && HAS_KEYBOARD && !typingElsewhere(document.activeElement, box)) box?.focus();
  }, [askedKey]);

  /** Escape closes the question, ⌥1 chooses its first answer, wherever the keyboard is in it. */
  const onQuestionKey = (e: React.KeyboardEvent) => {
    const el = e.target as HTMLElement;
    if (!asked || listOpen || e.nativeEvent.isComposing) return;
    if (el !== textareaRef.current && !el.closest("[data-question]")) return;
    // By key position: on a Mac, Option turns 1 into ¡.
    const digit = e.altKey && !e.metaKey && !e.ctrlKey && /^(?:Digit|Numpad)(\d)$/.exec(e.code)?.[1];
    const option = digit ? asked.current.options[Number(digit) - 1] : undefined;
    if (option) asked.choose(option);
    else if (e.key === "Escape") asked.close();
    else return;
    e.preventDefault();
    e.stopPropagation();
    textareaRef.current?.focus();
  };

  const send = useCallback(
    (how: SendAs) => {
      if (uploading) {
        setSendWhenReady(how);
        return;
      }
      const message = toMessage(draft);
      if (isBtwDraft && onBtw && (how === "send" || how === "queue")) {
        if (btwHasQuestion) {
          clearDraft();
          void onBtw(message.replace(/^\/btw\s*/i, ""));
        } else {
          onNotify("Type your question after /btw");
        }
        textareaRef.current?.focus();
        return;
      }
      if (how === "stop") {
        if (message) clearDraft();
        void onStopAndSend?.(message);
        return;
      }
      // An agent answers for itself: calling one waits for no reply that runs, and answers no question of it.
      if (calledIn(message).length > 0 && (how === "steer" || (how === "send" && !(draft.queued && streaming)))) {
        clearDraft();
        void onSubmit(message);
        return;
      }
      if (how === "send" && askedRef.current) {
        const { early, askAboutText, ready, answer } = askedRef.current;
        if (early === "noticed" && message && streaming && onQueue) askAboutText();
        else if (ready) answer();
        textareaRef.current?.focus();
        return;
      }
      if (how === "build") {
        clearDraft();
        onStartBuilding?.(message);
        return;
      }
      if (!message) return;
      const job = /^\/compare(?:\s+([^]*))?$/.exec(message);
      if (how === "compare" || (how === "send" && job && onCompare)) {
        onCompare?.(job ? (job[1] ?? "") : message, clearDraft);
        return;
      }
      const builtin = how === "send" && /^\/(clear|compact|agents|mcp|skills)$/.test(message) ? contextCommand(message.slice(1)) : undefined;
      clearDraft();
      if (builtin) builtin();
      else if (how === "subagent" && onDispatchSubagent) void onDispatchSubagent(message);
      else if ((how === "send" ? draft.queued && streaming : how !== "steer") && onQueue) void onQueue(message);
      else if (streaming && onSteer) void onSteer(message);
      else void onSubmit(message);
    },
    [btwHasQuestion, clearDraft, contextCommand, draft, isBtwDraft, onBtw, onCompare, onDispatchSubagent, onNotify, onQueue, onStartBuilding, onSteer, onStopAndSend, onSubmit, streaming, uploading],
  );

  useEffect(() => {
    if (!sendWhenReady || uploading) return;
    setSendWhenReady(null);
    send(sendWhenReady);
  }, [send, sendWhenReady, uploading]);


  const togglePolicy = () => {
    const next: AutonomyPolicy = policy === "full_bypass" ? "propose" : "full_bypass";
    onPolicyChange?.(next);
    return next;
  };

  const activeProviderCfg = providers.find((p) => p.id === providerId);
  // What supervision means depends on the agent: an old Codex, for one, can't ask during a reply.
  const agent = providers.find((p) => p.id === sys?.orchestrator_preview?.provider_id && providerId === "frontier-orchestrator") ?? activeProviderCfg;
  const policyDetail = (of: AutonomyPolicy) =>
    of === "auto_bounded" ? "Acts on its own and asks before risky steps." : (agent?.harness_capabilities?.permission_detail ?? "");
  const hasDraftContent = hasContent(draft);

  const sendMode = isBtwDraft && onBtw ? "side" : called.length > 0 && !(draft.queued && streaming) ? "agent" : asked ? (asked.last ? "answer" : "next") : streaming ? (draft.queued ? "queue" : "steer") : "send";
  const waiting = (needsInput && !streaming) || asked !== null;
  const SendIcon = SEND_MODES[sendMode].icon;
  const stopShown = (streaming || between) && Boolean(onStop);
  /** One round button at a time: Stop until there is something to send. Then Stop is in the menu beside Send. */
  const sendShown = !stopShown || hasDraftContent || Boolean(sendWhenReady || asked) || sendMode === "side";
  const sendOff = sendMode === "side" ? !btwHasQuestion : asked && sendMode !== "agent" ? !asked.ready : !hasDraftContent;
  const sendMenuShown = hasDraftContent || (streaming && queuedThoughts.length > 0) || (stopShown && sendShown);
  // Send and Stop share one place, so a press on Send right after it took the place of Stop was meant for Stop. Not when the
  // person has written something since, or that brought Send: who pastes something with the pointer already there means Send.
  const changedAt = useRef(-Infinity);
  const typed = useRef(false);
  useLayoutEffect(() => {
    changedAt.current = typed.current && sendShown ? -Infinity : performance.now();
    typed.current = false;
  }, [sendShown]);
  const settled = () => performance.now() - changedAt.current > JUST_CHANGED_MS;
  /** When Send was clicked. The second click of a double click lands on Stop and doesn't mean it. Every other one does. */
  const sentAt = useRef(-Infinity);

  const hasDiff = Boolean(
    diffStats && (diffStats.filesChanged > 0 || diffStats.additions > 0 || diffStats.deletions > 0),
  );
  const activeModel = modelsByProvider[providerId]?.find((m) => sanitizeModelId(m.id) === sanitizeModelId(model));
  const sizes = windowSizes(activeModel, activeProviderCfg);
  const usualSize = activeModel?.context_window ?? null;
  const size = contextWindowOverride ?? usualSize ?? sizes[0];
  const ghost = text || hasDraftContent || streaming || waiting ? null : suggestion;
  const toggleSlash = () => {
    if (slashOpen) return closeSlash();
    setSlashDismissedStart(null);
    setSlashManualOpen(true);
    setSlashIdx(0);
    textareaRef.current?.focus();
  };
  const limit = replyLimit(sys?.model_governance, providerId, sanitizeModelId(model));
  const setLimit =
    onMaxTokensChange && activeProviderCfg && (runsLocally(activeProviderCfg) || activeProviderCfg.provider_tier === "open_router" || activeModel?.supports_custom_max_tokens)
      ? (tokens: number | null) => onMaxTokensChange(providerId, sanitizeModelId(model), tokens)
      : null;

  const moreItems: MoreItem[] = [
    { id: "attach", label: "Attach a file", icon: Paperclip, run: () => fileInputRef.current?.click() },
    { id: "commands", label: "Commands and skills", icon: SquareSlash, value: HAS_KEYBOARD ? "/" : undefined, run: toggleSlash },
  ];
  if (phone) moreItems.splice(1, 0, {
    id: "controls", icon: Gauge, label: showControls ? "Hide controls" : "Model and usage",
    run: () => setShowControls(!showControls),
  });
  const show = useShowAndTell();
  if (show.status) {
    const thread = threadKey && !threadKey.startsWith("proj:") ? threadKey : undefined;
    moreItems.push({ id: "show", label: "Show and tell", icon: Lasso, value: shortcutText(show.status.shortcut), run: () => void openShowAndTell(thread, (message) => onNotify(message, { tone: "danger" })) });
  }
  if (canDictate) moreItems.push({ id: "dictate", label: "Dictate", icon: Mic, value: HAS_KEYBOARD ? KEYS.dictate : undefined, run: dictate });
  const { custom, askForCustomAgents } = useCustomAgents(!!activeModel?.custom_agents, providerId, projectId, threadKey && !threadKey.startsWith("proj:") ? threadKey : null);
  const modes = modeChoices(mode, agentMode, activeModel?.modes, custom);
  if (onModeChange) {
    moreItems.push({
      id: "mode",
      label: "Mode",
      icon: modes.now.icon,
      value: modes.now.label,
      choices: modes.all.map((choice) => ({
        label: choice.label,
        hint: choice.own ? "Only this agent" : { build: "Does the work", plan: "Proposes it first", ask: "Only answers", lead: "Its threads do the work" }[choice.mode],
        picked: choice === modes.now,
        run: () => onModeChange(choice.mode, choice.own),
      })),
    });
  }
  const efforts = getNativeEffortOptions(providerId, activeModel, (id) => effortIsAllowed(sys?.model_governance, id));
  if (efforts.length > 1) {
    const level = resolveEffortForModel(effort, efforts).effort;
    const now = efforts.find((option) => option.id === level) ?? efforts[0];
    moreItems.push({
      id: "effort",
      label: "Effort",
      icon: Gauge,
      value: now.label,
      choices: efforts.map((option) => ({ label: option.label, picked: option === now, run: () => onRouteChange(providerId, model, option.id, speed) })),
    });
  }
  const speeds = activeModel?.speeds ?? [];
  if (speeds.length > 0) moreItems.push(speedItem(speeds, speed ?? "", (next) => onRouteChange(providerId, model, effort, next)));
  if (onCompare) {
    const compare = () => (hasDraftContent ? send("compare") : onCompare("", () => {}));
    moreItems.push({ id: "compare", label: "Compare models", icon: Columns2, value: HAS_KEYBOARD ? "/compare" : undefined, run: compare });
  }
  moreItems.push({
    id: "goal",
    label: "Work until a goal is met",
    icon: Target,
    value: HAS_KEYBOARD ? "/goal" : undefined,
    run: () => {
      change(({ text }) => ({ text: goalCommand(text) ? text : `/goal ${text}` }));
      textareaRef.current?.focus();
    },
  });
  moreItems.push({
    id: "stash",
    label: hasDraftContent ? "Put this message aside" : "Messages put aside",
    icon: Archive,
    value: HAS_KEYBOARD ? KEYS.stash : undefined,
    run: () => {
      void (hasDraftContent ? stash.putAside() : stash.open());
      focusBox();
    },
  });
  if (text.trim()) moreItems.push({ id: "save-prompt", label: "Save as a prompt", icon: ScrollText, run: () => (prompts.save(draft), focusBox()) });
  const hasThread = Boolean(threadKey && !threadKey.startsWith("proj:"));
  const effectiveSandboxMode: SandboxMode = threadSandboxOverride ?? projectSandboxMode;
  if (onProjectSandboxChange) {
    const setSandbox = (next: SandboxMode) => {
      if (hasThread && threadSandboxOverride != null && onThreadSandboxChange) {
        onThreadSandboxChange(next);
      } else {
        onProjectSandboxChange(next);
      }
    };
    moreItems.push({
      id: "sandbox",
      label: "Sandbox",
      icon: effectiveSandboxMode === "off" ? ShieldOff : ShieldCheck,
      value: sandboxLabel(effectiveSandboxMode),
      choices: [
        ...sandboxChoices(effectiveSandboxMode, sandboxStatus, activeProviderCfg?.driver).map(({ mode, label, hint }) => ({
          label,
          hint,
          picked: mode === effectiveSandboxMode,
          run: () => setSandbox(mode),
        })),
        ...(hasThread && threadSandboxOverride != null && onThreadSandboxChange
          ? [
              {
                label: `Same as the project (${sandboxLabel(projectSandboxMode)})`,
                picked: false,
                run: () => onThreadSandboxChange(null),
              },
            ]
          : []),
      ],
    });
  }
  const ApprovalsIcon = policy === "full_bypass" ? ShieldOff : ShieldCheck;
  if (onPolicyChange) {
    moreItems.push({
      id: "approvals",
      label: "Approvals",
      icon: ApprovalsIcon,
      value: policyName(policy),
      stays: true,
      run: togglePolicy,
    });
  }
  if (sizes.length > 0 && onContextWindowChange) {
    moreItems.push({
      id: "context",
      label: "Context size",
      icon: Brain,
      value: windowLabel(size),
      choices: sizes.map((option, at) => ({
        label: windowLabel(option),
        hint: option === usualSize ? "Usual" : at === 0 ? "Remembers the most" : at === sizes.length - 1 ? "Fastest" : undefined,
        picked: windowLabel(option) === windowLabel(size),
        run: () => onContextWindowChange(windowChoice(option, usualSize)),
      })),
    });
  }
  if (setLimit) {
    const limits = REPLY_LIMITS.filter((tokens) => tokens === null || tokens <= size);
    if (limit && !limits.includes(limit)) limits.push(limit);
    moreItems.push({
      id: "reply",
      label: "Longest reply",
      icon: WrapText,
      value: formatTokenBudget(limit),
      choices: limits.map((tokens) => ({
        label: formatTokenBudget(tokens),
        hint: tokens ? `About ${Math.round((tokens * 0.75) / 100) * 100} words` : undefined,
        picked: tokens === limit,
        run: () => setLimit(tokens),
      })),
    });
  }

  const field = (
    <div data-message-field className="relative">
      <MentionLayer text={text} mentions={draft.mentions} box={textareaRef} className={BOX_TEXT} />
      {ghost && (
        <div data-suggestion="true" className={`nb-reveal pointer-events-none absolute inset-x-0 top-0 z-10 flex items-center gap-2 text-[var(--fg-subtle)] ${BOX_TEXT}`}>
          <span aria-hidden="true" dir="auto" className="min-w-0 truncate">{ghost}</span>
          <button
            type="button"
            tabIndex={-1}
            aria-label={`Use the suggestion: ${ghost}`}
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => (setText(ghost), focusBox())}
            className="nb-inline-target pointer-events-auto relative shrink-0 rounded-md border border-[var(--border)] px-1.5 py-px text-[10.5px] leading-4 transition-colors hover:text-[var(--fg)] touch:px-2 touch:text-[12px] touch:after:absolute touch:after:-inset-3"
          >
            {HAS_KEYBOARD ? "Tab" : "Use"}
          </button>
        </div>
      )}
      <textarea
        ref={textareaRef}
        aria-label={waiting ? "Your answer" : "Message"}
        rows={1}
        value={text}
        aria-description={ghost ? `Suggested: ${ghost}. Tab takes it.` : undefined}
        onChange={(e) => {
          typed.current = true;
          changedAt.current = -Infinity;
          const next = e.target.value;
          const nextCaret = e.target.selectionStart ?? next.length;
          setText(next);
          setCaret(nextCaret);
          stash.close();
          setSlashIdx(0);
          const nextSlash = slashAt(next, nextCaret);
          if (nextSlash) {
            if (slashDismissedStart !== null && nextSlash.start !== slashDismissedStart) {
              setSlashDismissedStart(null);
            }
          } else {
            setSlashDismissedStart(null);
            setSlashManualOpen(false);
          }
        }}
        onSelect={(e) => setCaret(e.currentTarget.selectionStart)}
        onPaste={(e) => {
          const asText = pasteAsText.current;
          pasteAsText.current = false;
          const pasted = e.clipboardData.getData("text/plain");
          if (asText && pasted) return;
          const files = filesIn(e.clipboardData);
          if (files.length > 0) {
            e.preventDefault();
            void attachFiles(files);
            return;
          }
          if (new Blob([pasted]).size > FILE_PASTE_BYTES) {
            e.preventDefault();
            void attachFiles([new File([pasted], "pasted-text.txt", { type: "text/plain" })]);
          } else if (pasted.length >= LONG_PASTE.characters || pasted.split("\n").length >= LONG_PASTE.lines) {
            e.preventDefault();
            addSnippet(pasted);
          } else if (/\]\(nb-(?:thread|model):/.test(pasted)) {
            // A reference to a thread copied elsewhere in the app.
            const { text: words, mentions: found } = toDraft(pasted);
            const { selectionStart: start, selectionEnd: end } = e.currentTarget;
            e.preventDefault();
            change((d) => ({ mentions: [...d.mentions.filter((m) => !found.some((f) => f.label === m.label)), ...found] }));
            applyEdit(e.currentTarget, { start, end, text: words, select: start + words.length });
          }
        }}
        onKeyUp={() => (pasteAsText.current = false)}
        onKeyDown={(e) => {
          const plain = !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey;
          if (e.shiftKey && (e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "v") {
            pasteAsText.current = true;
            return;
          }

          if (mentions.isOpen && !(mentions.finished && e.key === "Enter")) {
            if (mentions.busy && plain && (e.key === "Tab" || e.key === "Enter")) {
              mentions.pickWhenFound();
              return e.preventDefault();
            }
            if (mentionKeys.onKey(e)) return;
          }
          if (stash.isOpen && stashKeys.onKey(e)) return;

          // Escape works even when nothing matches.
          if (slashOpen) {
            if (e.key === "Escape") {
              e.preventDefault();
              e.stopPropagation();
              closeSlash();
              return;
            }
            const activeList = visibleSlashItemsRef.current;
            if (activeList.length > 0) {
              if (e.key === "ArrowDown") {
                e.preventDefault();
                setSlashIdx((i) => (i + 1) % activeList.length);
                return;
              }
              if (e.key === "ArrowUp") {
                e.preventDefault();
                setSlashIdx((i) => (i - 1 + activeList.length) % activeList.length);
                return;
              }
              if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey && !e.metaKey && !e.ctrlKey)) {
                e.preventDefault();
                const chosen = activeList[Math.min(slashIdx, activeList.length - 1)];
                if (chosen) handleSelectSlashItem(chosen);
                return;
              }
            }
          }

          if (ghost && plain && (e.key === "Tab" || e.key === "ArrowRight")) {
            e.preventDefault();
            setText(ghost);
            focusBox();
            return;
          }

          if (e.key === "ArrowUp" && e.altKey && !e.metaKey && !e.ctrlKey && !e.shiftKey && !hasDraftContent && queuedThoughts.length > 0) {
            e.preventDefault();
            onEditQueued(queuedThoughts[queuedThoughts.length - 1]);
            return;
          }
          if (recall.onKey(e)) return;

          if ((e.key === "PageUp" || e.key === "PageDown") && onScrollTimelinePage) {
            e.preventDefault();
            onScrollTimelinePage(e.key === "PageUp" ? -1 : 1);
            return;
          }

          const command = e.metaKey || e.ctrlKey;
          // Touch keyboards have no ⇧↵, so ↵ is a new line there and the button sends.
          const sends = e.key === "Enter" && !e.altKey && (command || (!e.shiftKey && HAS_KEYBOARD));
          if (sends) {
            e.preventDefault();
            send(command ? (e.shiftKey ? "subagent" : "queue") : "send");
            return;
          }
          const { selectionStart, selectionEnd } = e.currentTarget;
          const edit = editForKey(e, text, selectionStart, selectionEnd);
          if (edit) {
            e.preventDefault();
            applyEdit(e.currentTarget, edit);
            return;
          }
          // ⇧Tab switches between planning and building. With a question above, it goes to its answers.
          if (e.key === "Tab" && e.shiftKey && !command && !e.altKey && !asked && !listOpen) {
            if (onModeChange) {
              e.preventDefault();
              const next: TurnMode = mode === "plan" ? "build" : "plan";
              onModeChange(next, "");
            } else if (onPolicyChange) {
              e.preventDefault();
              const next = togglePolicy();
              onNotify(`${policyName(next)}. ${policyDetail(next)}`);
            }
          }
        }}
        placeholder={
          ghost
            ? ""
            : asked
              ? asked.current.placeholder || (asked.current.options.length > 0 ? "Or type your own answer" : "Type your answer")
              : streaming
              ? HAS_KEYBOARD && !phone
                ? `Steer this turn${KEYS.queue && `, or ${KEYS.queue} to queue`}`
                : "Steer this turn"
              : needsInput
                ? "Type your answer"
                : phone
                  ? mode === "build"
                    ? "Ask or build"
                    : "Message"
                : threadKey?.startsWith("thr_loop_")
                  ? "Ask about the goal, progress or blockers"
                : isMasterView
                  ? `Ask ${projectTitle} Master`
                  : planReady
                    ? "What should change in the plan?"
                    : mode === "lead"
                      ? `What should get done${projectTitle && ` in ${projectTitle}`}?`
                    : mode === "plan"
                      ? `What should be planned${projectTitle && ` in ${projectTitle}`}?`
                      : !projectTitle
                        ? "Ask anything"
                        : mode === "ask"
                          ? `Ask about ${projectTitle}`
                          : `Ask or build in ${projectTitle}`
        }
        className={`nb-composer-input relative max-h-[180px] min-h-[52px] w-full resize-none overflow-x-hidden overflow-y-auto bg-transparent ${BOX_TEXT} text-[var(--fg)] caret-[var(--accent)] placeholder-[var(--fg-subtle)] focus:outline-none focus-visible:outline-none`}
      />
    </div>
  );

  return (
    <div
      data-phone-dock={phone || undefined}
      className={
        centered
          ? "w-full"
          : floating
            ? "nb-composer-fade-skirt pointer-events-none absolute inset-x-0 bottom-0 z-20 px-3.5 pt-14 pb-5 sm:px-5"
            : "shrink-0 px-3.5 pt-2 pb-5 sm:px-5"
      }
    >
      <div
        data-composer-width={centered ? "centered-hero" : "centered"}
        className="pointer-events-auto relative mx-auto w-full max-w-[820px] space-y-2"
      >
        {showJumpBottom && onJumpBottom && (
          <div className="pointer-events-none flex justify-end pr-1 pb-1.5">
            <button
              type="button"
              data-jump-bottom="true"
              onClick={onJumpBottom}
              style={{
                backgroundColor: "var(--surface-modal, var(--surface))",
                boxShadow: "var(--shadow-popover)",
              }}
              className="nb-reveal pointer-events-auto inline-flex items-center gap-1.5 rounded-full border border-[var(--border-strong)] px-3.5 py-1 text-[11.5px] font-medium text-[var(--fg)] transition hover:brightness-110 active:scale-95"
            >
              <ArrowDown className="size-3.5 text-[var(--accent)]" />
              <span>Latest</span>
            </button>
          </div>
        )}
        {canToggleWorktree && onWorkspaceModeChange && (
          <div
            role="group"
            aria-label="Where this thread works"
            data-workspace-mode-toggle="true"
            data-workspace-mode={environment.kind}
            className="nb-segmented-glass inline-flex items-center rounded-full border border-[var(--border)] p-0.5 text-[11px] font-medium"
          >
            {WORKSPACE_MODES.filter(({ mode }) => mode !== "boat" || canRent).map(({ mode, label, hint, icon: Icon }) => (
              <Tooltip key={mode} label={label} hint={hint} side="top">
                <button
                  type="button"
                  aria-pressed={environment.kind === mode}
                  data-workspace-mode-option={mode}
                  onClick={() => onWorkspaceModeChange(mode)}
                  className={`inline-flex h-6 items-center gap-1.5 rounded-full px-2.5 transition-colors duration-150 touch:h-10 sm:touch:px-4 ${
                    environment.kind === mode
                      ? "nb-segmented-pill-active text-[var(--fg)]"
                      : "text-[var(--fg-subtle)] hover:text-[var(--fg)]"
                  }`}
                >
                  <Icon className="h-3 w-3 shrink-0" />
                  {label}
                </button>
              </Tooltip>
            ))}
            {onEnvironmentChange && (
              <EnvironmentPicker
                projectId={projectId}
                threadId={threadKey && !threadKey.startsWith("proj:") ? threadKey : undefined}
                value={environment}
                onChoose={onEnvironmentChange}
                className={`inline-flex h-6 items-center gap-1.5 rounded-full px-2.5 transition-colors duration-150 touch:h-10 sm:touch:px-4 ${
                  environmentName(environment) ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-subtle)] hover:text-[var(--fg)]"
                }`}
              />
            )}
          </div>
        )}
        {hasDiff && diffStats && !centered && (
          <div className="flex items-center justify-between px-1">
            <ReviewChanges diffStats={diffStats} onOpenDiff={onOpenDiff} />
          </div>
        )}
        {btwItems && btwItems.length > 0 && onDismissBtw && (
          <BtwSideCard
            items={btwItems}
            onDismiss={onDismissBtw}
            onDismissAll={onDismissAllBtw}
            onInsertToComposer={(text) => {
              addToDraft(effectiveKey, { text });
            }}
          />
        )}
        {above}
        <div
          ref={composerWrapRef}
          data-composer-thread={threadKey}
          data-composer-shell="true"
          onKeyDownCapture={asked ? onQuestionKey : undefined}
          data-composer-needs-input={waiting ? "true" : undefined}
          style={
            dragging > 0
              ? { borderColor: "var(--accent)", boxShadow: "0 0 0 1px var(--accent)" }
              : waiting
                ? { borderColor: "color-mix(in srgb, var(--status-input) 48%, transparent)" }
                : undefined
          }
          className="nb-composer-shell rounded-[24px] peer-[:not(:empty)]/retry:hidden"
        >
          <div aria-hidden="true" data-composer-glass-bg="true" className="nb-composer-glass-bg" />
          {dragging > 0 && (
            <div
              data-window-drop-overlay="true"
              className="pointer-events-none fixed inset-0 z-40 flex items-center justify-center bg-[var(--bg)]/55 backdrop-blur-md"
            >
              <div className="nb-pop flex flex-col items-center gap-3 rounded-3xl border-2 border-dashed border-[var(--accent)] bg-[var(--surface-modal,var(--surface))]/95 px-10 py-7 shadow-2xl">
                <span className="flex h-11 w-11 items-center justify-center rounded-2xl bg-[var(--accent-soft)] text-[var(--accent)]">
                  <Paperclip className="h-5 w-5" />
                </span>
                <span className="text-[14px] font-semibold tracking-[-0.015em] text-[var(--fg)]">
                  Drop to attach {dragging === 1 ? "this file" : `${dragging} files`}
                </span>
              </div>
            </div>
          )}
          {mentions.isOpen && (
            <PickList label={mentions.label} picks={mentionPicks} at={mentionKeys.at} busy={mentions.busy} empty={mentions.empty} onChoose={mentionKeys.choose} onPick={mentions.pick} />
          )}
          {stash.isOpen && (
            <PickList label="Messages put aside" picks={stash.picks} at={stashKeys.at} empty="" onChoose={stashKeys.choose} onPick={({ item }) => void stash.bringBack(item)} />
          )}
          {asked && <QuestionPart question={asked} onQueueText={() => { send("queue"); textareaRef.current?.focus(); }} />}
          {"problem" in dictation && <KeptRecording dictation={dictation} />}
          {planReady && !asked && !streaming && onStartBuilding && (
            <div data-plan-ready="true" className="nb-reveal relative flex items-center gap-2 border-b border-[var(--border)]/70 py-2 pr-2.5 pl-4 text-[12px]">
              <ListChecks aria-hidden="true" className="size-3.5 shrink-0 text-[var(--accent)]" />
              <p className="min-w-0 flex-1 truncate font-medium text-[var(--fg)]">The plan is ready</p>
              <button
                type="button"
                data-start-building="true"
                onClick={() => send("build")}
                className="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-2.5 font-medium text-[var(--accent-fg)] transition hover:brightness-110 active:scale-[0.97] touch:h-11"
              >
                <Hammer aria-hidden="true" className="size-3.5" />
                Start building
              </button>
            </div>
          )}
          {needsInput && !streaming && (
            <div
              data-composer-input-banner="true"
              className="relative flex items-center justify-between gap-2 border-b border-[var(--status-input)]/22 bg-[var(--status-input-soft)]/55 px-4 py-1.5 text-[11.5px]"
            >
              <span className="inline-flex items-center gap-1.5 font-medium text-[var(--status-input)]">
                <HelpCircle className="h-3.5 w-3.5 shrink-0" />
                <span>Waiting for your answer</span>
              </span>
              {onDismissNeedsInput && (
                <button
                  type="button"
                  aria-label="Dismiss"
                  onClick={onDismissNeedsInput}
                  className="rounded-md px-1.5 py-0.5 text-[10.5px] text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
                >
                  Dismiss
                </button>
              )}
            </div>
          )}
          <SlashCommandPalette
            open={slashOpen}
            query={slashQuery}
            showInlineSearch={slashManualOpen && !activeSlash}
            commands={slashCommands}
            agents={slashAgents}
            skills={slashSkills}
            loading={skillsLoading}
            selectedIndex={slashIdx}
            onSelectedIndexChange={setSlashIdx}
            onVisibleItemsChange={(items) => {
              visibleSlashItemsRef.current = items;
            }}
            onSelect={handleSelectSlashItem}
            onClose={closeSlash}
          />
          {(called.length > 0 || armedSlashes.length > 0) && (
            <div className="relative flex flex-wrap items-center gap-1.5 px-4 pt-2.5 pb-0">
              {called.map((member) => (
                <span key={member.id} data-called={member.name} className="nb-reveal inline-flex min-w-0 items-center gap-1.5 rounded-full bg-[var(--glass-pill)] px-2.5 py-0.5 text-[11px]">
                  <Bot aria-hidden className="h-3 w-3 shrink-0 text-[var(--accent)]" />
                  <span className="min-w-0 truncate">
                    <span className="font-medium">{member.name}</span> <span className="text-[var(--fg-muted)]">{member.does}</span>
                  </span>
                </span>
              ))}
              {armedSlashes.map((armed) => (
                <span
                  key={`${armed.kind}-${armed.name}`}
                  data-armed-slash-pill="true"
                  data-armed-slash-name={armed.name}
                  className={`nb-reveal inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 tabular-nums text-[10px] font-medium ${
                    armed.isBtw
                      ? "border-[var(--status-input)]/45 bg-[var(--status-input-soft)] text-[var(--status-input)]"
                      : armed.readOnly
                        ? "border-[var(--warning)]/35 bg-[var(--warning)]/12 text-[var(--warning)]"
                        : armed.kind === "skill"
                          ? "border-[var(--success)]/35 bg-[var(--success)]/12 text-[var(--success)]"
                          : "border-[var(--accent)]/35 bg-[var(--accent-soft)] text-[var(--accent)]"
                  }`}
                >
                  {armed.isBtw ? (
                    <MessageSquarePlus className="size-2.5 shrink-0" />
                  ) : armed.readOnly ? (
                    <Lock className="size-2.5 shrink-0" />
                  ) : (
                    <Sparkles className="size-2.5 shrink-0" />
                  )}
                  <span>/{armed.name}</span>
                  <span className="opacity-80">
                    ·{" "}
                    {armed.isBtw
                      ? "Answered on the side"
                      : armed.readOnly
                        ? "Read-only"
                        : armed.kind === "skill"
                          ? "Skill"
                          : "Command"}
                  </span>
                  <button
                    type="button"
                    aria-label={`Remove /${armed.name}`}
                    onClick={() => removeArmedSlash(armed.name)}
                    className="ml-0.5 rounded-full p-0.5 hover:bg-[var(--surface-hover)]"
                  >
                    <X className="size-2.5" />
                  </button>
                </span>
              ))}
            </div>
          )}
          {secretFound && (
            <div
              data-secret-warning-chip="true"
              className="nb-reveal relative flex flex-wrap items-center justify-between gap-2 border-b border-[var(--warning)]/30 bg-[var(--warning)]/12 px-4 py-1.5 text-[11.5px]"
            >
              <span className="inline-flex items-center gap-1.5 font-medium text-[var(--warning)]">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                <span>This looks like it includes a key or password</span>
              </span>
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  data-redact-secrets-btn="true"
                  onClick={() => change((d) => ({ text: redactSecrets(d.text), snippets: d.snippets.map((s) => ({ ...s, content: redactSecrets(s.content) })) }))}
                  className="rounded-md border border-[var(--warning)]/40 bg-[var(--warning)]/18 px-2 py-0.5 text-[10.5px] font-semibold text-[var(--warning)] hover:brightness-110"
                >
                  Remove it
                </button>
                <button
                  type="button"
                  onClick={() => setSecretWarningDismissed(true)}
                  className="rounded-md px-1.5 py-0.5 text-[10.5px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
                >
                  Keep it
                </button>
              </div>
            </div>
          )}
          <DraftChips
            draftKey={effectiveKey}
            draft={draft}
            change={change}
            onRemoveFile={detach}
            onExpandSnippet={({ id, content }) => {
              change((d) => ({ text: d.text ? `${d.text.trimEnd()}\n${content}` : content, snippets: d.snippets.filter((s) => s.id !== id) }));
              focusBox();
            }}
            onDone={focusBox}
          />
          <input
            ref={fileInputRef}
            type="file"
            multiple
            className="hidden"
            onChange={(e) => {
              const files = Array.from(e.target.files ?? []);
              e.target.value = "";
              if (files.length > 0) void attachFiles(files);
            }}
          />
          <p role="status" className="sr-only">
            {recall.place > 0 && `Earlier message ${recall.place}. Escape empties the box.`}
          </p>
          <div data-compose-row className="contents">
          {field}
          {speaking && <DictationBar dictation={dictation} elsewhere={dictation.draftKey !== effectiveKey} onDone={focusBox} />}
          <RikuMaterializeOverlay draftKey={effectiveKey} textareaRef={textareaRef} />
          <div
            ref={toolbarRef}
            data-composer-toolbar="true"
            hidden={speaking}
            // Keep the expanded row under the finger until a tapped control gets its click.
            onMouseDown={(e) => {
              if (phone && document.activeElement === textareaRef.current && (e.target as Element).closest("button")) e.preventDefault();
            }}
            data-one-line={phone && !showControls && !waiting && !ghost && !text && !worksIn &&
              policy !== "auto_bounded" && policy !== "full_bypass" ? "true" : undefined}
            className="relative flex items-center gap-x-0.5 px-2.5 pb-2.5"
          >
            <ComposerMoreMenu items={moreItems} onOpen={() => (askForCustomAgents(), show.refresh())} faster={speeds.find((one) => one.id === speed)} />
            <ModelPicker
              providers={providers}
              modelsByProvider={modelsByProvider}
              sys={sys}
              providerId={providerId}
              model={model}
              effort={effort}
              speed={speed}
              onOpenProviders={onOpenProviders}
              onEnsureModels={onEnsureModels}
              onChange={onRouteChange}
              onNotify={onNotify}
            >
              {onModeChange && <ModeMenu {...modes} agent={activeProviderCfg?.display_name ?? ""} custom={custom} onOpen={askForCustomAgents} onChange={onModeChange} />}
              {worksIn && <HeldElsewhere inContainer={worksIn === "container"} />}
              {onProjectSandboxChange && onSandboxPortsChange && (
                <SandboxMenu
                  projectMode={projectSandboxMode}
                  threadOverride={threadSandboxOverride}
                  hasThread={hasThread}
                  status={sandboxStatus}
                  driver={activeProviderCfg?.driver}
                  onChangeProject={onProjectSandboxChange}
                  onChangeThread={onThreadSandboxChange}
                  ports={sandboxPorts}
                  onChangePorts={onSandboxPortsChange}
                />
              )}
            </ModelPicker>
            {limit && setLimit && (
              <Tooltip label={`Replies stop at ${formatTokenBudget(limit)} tokens`} hint="Click to remove the limit" side="top">
                <button type="button" data-reply-limit="true" aria-label={`Replies stop at ${formatTokenBudget(limit)} tokens. Remove the limit`} onClick={() => setLimit(null)} className={`${OPTION_ON} nb-c-hide-4`}>
                  <WrapText className="size-3.5 shrink-0" />
                  <span className="tabular-nums">{formatTokenBudget(limit)}</span>
                </button>
              </Tooltip>
            )}
            <div className="ml-auto flex shrink-0 items-center gap-0.5 pl-1">
              <IntegrationsPopover
                projectId={projectId}
                onOpenIntegrations={(focus) => onOpenSettings("integrations", focus)}
                onNotify={onNotify}
              />
              <UsageHorizonBar
                sys={sys}
                providers={providers}
                providerId={providerId}
                model={model}
                effort={effort}
                isEmptyThread={centered}
                contextStats={contextStats}
                onRolloverEpoch={onRolloverEpoch}
                onCompact={onCompact}
                onCancelCompact={onCancelCompact}
                compacting={compacting}
                compactPending={compactPending}
                onToggleAutoCompact={onToggleAutoCompact}
                threadUsage={threadUsage}
                onRouteChange={onRouteChange}
                onOpenProviders={onOpenProviders}
              />
              {onPolicyChange && (
                <Tooltip
                  label={policyName(policy)}
                  hint={onModeChange ? `${policyDetail(policy)} Click to switch.` : `${policyDetail(policy)} Click or press ⇧Tab to switch.`}
                  tone={policy === "full_bypass" ? "danger" : policy === "auto_bounded" ? "warning" : undefined}
                  side="top"
                >
                  <button
                    type="button"
                    data-composer-autonomy-btn="true"
                    data-autonomy-policy={policy}
                    aria-label={`Approvals: ${policyName(policy)}`}
                    onClick={togglePolicy}
                    className="nb-composer-icon nb-c-hide-6"
                  >
                    <ApprovalsIcon className={`size-4 ${policy === "full_bypass" ? "text-[var(--danger)]" : policy === "auto_bounded" ? "text-[var(--warning)]" : ""}`} />
                  </button>
                </Tooltip>
              )}
              {/* One place: the other ways to send matter once there is something to send, dictation before that. */}
              {sendMenuShown ? (
                <SendMenu
                  joined={sendShown ? (sendOff ? "quiet" : sendMode === "side" ? "side" : "send") : undefined}
                  onStop={stopShown && sendShown ? () => void onStop?.() : undefined}
                  streaming={streaming}
                  hasDraft={hasDraftContent}
                  queuedCount={queuedThoughts.length}
                  onSend={() => send(sendMode === "queue" ? "steer" : "send")}
                  onQueue={() => send("queue")}
                  onSubagent={onDispatchSubagent && (() => send("subagent"))}
                  onStopAndSend={onStopAndSend && (() => send("stop"))}
                  onCompare={onCompare && (() => send("compare"))}
                />
              ) : (
                canDictate && (
                  <Tooltip label="Dictate" hint="Written down on this computer. Nothing is uploaded." shortcut={HAS_KEYBOARD ? KEYS.dictate : undefined} side="top">
                    <button type="button" data-voice-mic-btn="true" aria-label="Dictate" onClick={dictate} className="nb-composer-icon nb-c-hide-5">
                      <Mic className="size-4" />
                    </button>
                  </Tooltip>
                )
              )}
              {/* Send and Stop have the same place, so nothing the pointer is on its way to moves. */}
              {sendShown && (
                <Tooltip
                  label={sendWhenReady ? "Sending when the files are ready" : SEND_MODES[sendMode].label}
                  hint={sendWhenReady ? "Click to keep editing instead" : SEND_MODES[sendMode].hint}
                  shortcut={sendWhenReady || !HAS_KEYBOARD ? undefined : "↵"}
                  tone="accent"
                  side="top"
                >
                  <button
                    type="button"
                    data-send-button="true"
                    data-btw-submit={sendMode === "side" ? "true" : undefined}
                    data-steer-button={sendMode === "steer" ? "true" : undefined}
                    aria-label={sendWhenReady ? "Cancel sending" : SEND_MODES[sendMode].label}
                    onClick={(e) => {
                      if (sendWhenReady) return setSendWhenReady(null);
                      if (!settled()) return;
                      sentAt.current = e.timeStamp;
                      send("send");
                    }}
                    disabled={sendOff}
                    className={`flex size-8 shrink-0 items-center justify-center border transition-all duration-150 ${sendMenuShown ? "rounded-r-full" : "ml-1 rounded-full enabled:hover:scale-[1.07] enabled:active:scale-90"} enabled:border-transparent enabled:shadow-[0_4px_14px_-3px_var(--accent-glow)] enabled:hover:brightness-110 disabled:border-[var(--border)] disabled:bg-[var(--surface-active)] disabled:text-[var(--fg-subtle)] ${
                      sendMode === "side"
                        ? "bg-[var(--status-input)] text-[var(--status-input-fg)]"
                        : "bg-[var(--accent)] text-[var(--accent-fg)]"
                    }`}
                  >
                    {sendWhenReady ? (
                      <Loader2 className="h-3.5 w-3.5 motion-safe:animate-spin" />
                    ) : (
                      <SendIcon className={SendIcon === ArrowUp ? "h-4 w-4" : "h-3.5 w-3.5"} />
                    )}
                  </button>
                </Tooltip>
              )}
              {stopShown && !sendShown && (
                <Tooltip
                  label="Stop"
                  hint={streaming ? "Or type a message to steer the running turn" : undefined}
                  tone="danger"
                  side="top"
                >
                  <button
                    type="button"
                    data-stop-turn-btn="true"
                    aria-label="Stop"
                    onClick={(e) => e.timeStamp - sentAt.current > JUST_CHANGED_MS && void onStop?.()}
                    className="ml-1 flex size-8 shrink-0 items-center justify-center rounded-full border border-[var(--danger)]/45 bg-[var(--danger)]/16 text-[var(--danger)] transition-all duration-150 hover:bg-[var(--danger)]/28 active:scale-90"
                  >
                    <Square className="h-2.5 w-2.5 fill-current" />
                  </button>
                </Tooltip>
              )}
            </div>
          </div>
          </div>
        </div>
      </div>
    </div>
  );
});
