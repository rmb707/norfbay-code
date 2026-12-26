import { useCallback, useEffect, useId, useMemo, useRef, useState, type FormEvent } from "react";
import {
  AlertTriangle,
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
  EyeOff,
  FileText,
  FlaskConical,
  Folder,
  Pencil,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  Trash2,
  User,
  X,
} from "lucide-react";
import { api, errorText, inPlaceOf } from "../api";
import { moveBetweenTabs } from "../tabKeys";
import type {
  DiscoveredRule,
  MemoryCounts,
  MemoryItem,
  SavedMemory,
  MemoryKind,
  MemoryScope,
  Guidance,
  RuleMatch,
  RuleSource,
} from "../types";
import { FIELD, LABEL, PRIMARY } from "./formStyles";
import { Tooltip } from "./Tooltip";

type PanelTab = "memory" | "rules";

const EMPTY_COUNTS: MemoryCounts = {
  active: 0,
  pending_review: 0,
  pinned: 0,
  forgotten: 0,
};

const EMPTY_SOURCES: Record<RuleSource, number> = {
  nb_rule: 0,
  cursor_rule: 0,
  agents_md: 0,
  claude_md: 0,
  copilot_instructions: 0,
};

const SCOPE_LABELS: Record<MemoryScope, string> = {
  project: "This project",
  user: "Every project",
};

const KIND_LABELS: Record<MemoryKind, string> = {
  preference: "Preference",
  convention: "Convention",
  architecture: "Architecture",
  pitfall: "Pitfall",
  feedback: "Feedback",
};

const SOURCE_LABELS: Record<RuleSource, string> = {
  nb_rule: "NB Code",
  cursor_rule: "Cursor",
  agents_md: "AGENTS.md",
  claude_md: "CLAUDE.md",
  copilot_instructions: "Copilot",
};

const SOURCE_ORDER: RuleSource[] = [
  "nb_rule",
  "cursor_rule",
  "agents_md",
  "claude_md",
  "copilot_instructions",
];

function nbRuleFilename(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  const marker = "/.nb/rules/";
  const idx = normalized.indexOf(marker);
  if (idx >= 0) return normalized.slice(idx + marker.length);
  return normalized.startsWith(".nb/rules/") ? normalized.slice(".nb/rules/".length) : normalized;
}

const count = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

const SECONDARY_BTN =
  "inline-flex min-h-8 shrink-0 items-center justify-center gap-1 rounded-lg border border-[var(--border-strong)] bg-[var(--surface-elevated)] px-2.5 text-[11px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50 touch:min-h-11";

const BADGE_BASE =
  "inline-flex max-w-full items-center gap-1 rounded-md px-1.5 py-0.5 text-[10.5px] font-medium leading-tight [overflow-wrap:anywhere]";

export function MemoryRulesPanel({
  projectId,
  lastReply,
  onNotify,
}: {
  projectId: string;
  /** What the agent of the open chat had for its last reply. */
  lastReply?: Guidance;
  onNotify?: (msg: string, opts?: { tone?: "success" | "danger" }) => void;
}) {
  const idPrefix = useId();
  const onNotifyRef = useRef(onNotify);
  onNotifyRef.current = onNotify;

  const [tab, setTab] = useState<PanelTab>("memory");
  const [error, setError] = useState<string | null>(null);

  const [memories, setMemories] = useState<MemoryItem[]>([]);
  const [counts, setCounts] = useState<MemoryCounts>(EMPTY_COUNTS);
  /** The titles of the threads that memories come from. */
  const [threads, setThreads] = useState<Record<string, string>>({});
  const [memoriesLoading, setMemoriesLoading] = useState(false);
  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [includeForgotten, setIncludeForgotten] = useState(false);
  const [busyMemoryId, setBusyMemoryId] = useState<string | null>(null);

  const [showMemoryForm, setShowMemoryForm] = useState(false);
  const [editingMemoryId, setEditingMemoryId] = useState<string | null>(null);
  const [memScope, setMemScope] = useState<MemoryScope>("project");
  const [memKind, setMemKind] = useState<MemoryKind>("preference");
  const [memTitle, setMemTitle] = useState("");
  const [memContent, setMemContent] = useState("");
  const [memGlobs, setMemGlobs] = useState("");
  const [memPinned, setMemPinned] = useState(false);
  const [savingMemory, setSavingMemory] = useState(false);

  const [rules, setRules] = useState<DiscoveredRule[]>([]);
  const [leftOut, setLeftOut] = useState(0);
  const [sources, setSources] = useState<Record<RuleSource, number>>(EMPTY_SOURCES);
  const [rulesLoading, setRulesLoading] = useState(false);
  const [expandedRuleId, setExpandedRuleId] = useState<string | null>(null);

  const [testPath, setTestPath] = useState("");
  const [testingRules, setTestingRules] = useState(false);
  const [testResult, setTestResult] = useState<{ path: string; matches: RuleMatch[] } | null>(null);

  const [showRuleForm, setShowRuleForm] = useState(false);
  const [editingRulePath, setEditingRulePath] = useState<string | null>(null);
  const [ruleFilename, setRuleFilename] = useState("");
  const [ruleDescription, setRuleDescription] = useState("");
  const [ruleAlwaysApply, setRuleAlwaysApply] = useState(false);
  const [ruleGlobs, setRuleGlobs] = useState("");
  const [ruleBody, setRuleBody] = useState("");
  const [savingRule, setSavingRule] = useState(false);

  const memorySeqRef = useRef(0);
  const rulesSeqRef = useRef(0);
  const testSeqRef = useRef(0);

  const notify = useCallback((msg: string, opts?: { tone?: "success" | "danger" }) => {
    onNotifyRef.current?.(msg, opts);
  }, []);

  useEffect(() => {
    if (!query) {
      setDebouncedQuery("");
      return;
    }
    const timer = window.setTimeout(() => setDebouncedQuery(query), 180);
    return () => window.clearTimeout(timer);
  }, [query]);

  useEffect(() => {
    setError(null);
    setShowMemoryForm(false);
    setEditingMemoryId(null);
    setShowRuleForm(false);
    setEditingRulePath(null);
    setExpandedRuleId(null);
    setTestPath("");
    setTestResult(null);
  }, [projectId]);

  const loadMemories = useCallback(async () => {
    const seq = ++memorySeqRef.current;
    setMemoriesLoading(true);
    try {
      const res = await api.listMemories(projectId, debouncedQuery, includeForgotten);
      if (seq !== memorySeqRef.current) return;
      setMemories(res.memories);
      setCounts(res.counts);
      setThreads(res.threads);
      setError(null);
    } catch (err) {
      if (seq !== memorySeqRef.current) return;
      setError(`Memories could not be loaded: ${errorText(err)}`);
    } finally {
      if (seq === memorySeqRef.current) setMemoriesLoading(false);
    }
  }, [projectId, debouncedQuery, includeForgotten]);

  const loadRules = useCallback(async () => {
    const seq = ++rulesSeqRef.current;
    setRulesLoading(true);
    try {
      const res = await api.listProjectRules(projectId);
      if (seq !== rulesSeqRef.current) return;
      setRules(res.rules);
      setSources(res.sources);
      setLeftOut(res.left_out);
      setError(null);
    } catch (err) {
      if (seq !== rulesSeqRef.current) return;
      setError(`Rules could not be loaded: ${errorText(err)}`);
    } finally {
      if (seq === rulesSeqRef.current) setRulesLoading(false);
    }
  }, [projectId]);

  useEffect(() => {
    void loadMemories();
  }, [loadMemories]);

  useEffect(() => {
    void loadRules();
  }, [loadRules]);

  useEffect(() => {
    const again = () => {
      void loadMemories();
      void loadRules();
    };
    const events = ["nb-memories-changed", "nb-turn-complete", "nb-daemon-reconnected"];
    for (const event of events) window.addEventListener(event, again);
    return () => {
      for (const event of events) window.removeEventListener(event, again);
    };
  }, [loadMemories, loadRules]);

  const runRuleTest = useCallback(
    async (rawPath: string) => {
      const target = rawPath.trim();
      if (!target) return;
      const seq = ++testSeqRef.current;
      setTestingRules(true);
      try {
        const res = await api.testProjectRules(projectId, target);
        if (seq !== testSeqRef.current) return;
        setTestResult(res);
        setError(null);
      } catch (err) {
        if (seq !== testSeqRef.current) return;
        const msg = `Could not test path: ${errorText(err)}`;
        setError(msg);
        notify(msg, { tone: "danger" });
      } finally {
        if (seq === testSeqRef.current) setTestingRules(false);
      }
    },
    [projectId, notify],
  );

  const resetMemoryForm = () => {
    setShowMemoryForm(false);
    setEditingMemoryId(null);
    setMemScope("project");
    setMemKind("preference");
    setMemTitle("");
    setMemContent("");
    setMemGlobs("");
    setMemPinned(false);
  };

  const openAddMemory = () => {
    setEditingMemoryId(null);
    setMemScope("project");
    setMemKind("preference");
    setMemTitle("");
    setMemContent("");
    setMemGlobs("");
    setMemPinned(false);
    setShowMemoryForm(true);
  };

  const openEditMemory = (item: MemoryItem) => {
    setEditingMemoryId(item.id);
    setMemScope(item.scope);
    setMemKind(item.kind);
    setMemTitle(item.title);
    setMemContent(item.content);
    setMemGlobs(item.globs ?? "");
    setMemPinned(item.pinned);
    setShowMemoryForm(true);
  };

  const handleSaveMemory = async (e: FormEvent) => {
    e.preventDefault();
    const title = memTitle.trim();
    const content = memContent.trim();
    if (!title || !content || savingMemory) return;
    setSavingMemory(true);
    try {
      const globs = memGlobs.trim();
      if (editingMemoryId) {
        await api.updateMemory(editingMemoryId, {
          title,
          content,
          kind: memKind,
          globs,
          pinned: memPinned,
        });
        notify("Memory updated", { tone: "success" });
      } else {
        const { replaced } = await api.saveMemory({
          scope: memScope,
          project_id: memScope === "project" ? projectId : null,
          kind: memKind,
          title,
          content,
          globs,
          pinned: memPinned,
        });
        notify(inPlaceOf("Memory saved", replaced), { tone: "success" });
      }
      resetMemoryForm();
      await loadMemories();
    } catch (err) {
      const msg = `Could not save memory: ${errorText(err)}`;
      setError(msg);
      notify(msg, { tone: "danger" });
    } finally {
      setSavingMemory(false);
    }
  };

  const runMemoryAction = async (
    id: string,
    failLabel: string,
    action: () => Promise<SavedMemory | { ok: boolean }>,
    okLabel?: string,
  ) => {
    setBusyMemoryId(id);
    try {
      const done = await action();
      await loadMemories();
      if (okLabel) notify(inPlaceOf(okLabel, "replaced" in done ? done.replaced : []), { tone: "success" });
    } catch (err) {
      const msg = `${failLabel}: ${errorText(err)}`;
      setError(msg);
      notify(msg, { tone: "danger" });
    } finally {
      setBusyMemoryId(null);
    }
  };

  const resetRuleForm = () => {
    setShowRuleForm(false);
    setEditingRulePath(null);
    setRuleFilename("");
    setRuleDescription("");
    setRuleAlwaysApply(false);
    setRuleGlobs("");
    setRuleBody("");
  };

  const openNewRule = () => {
    setEditingRulePath(null);
    setRuleFilename("");
    setRuleDescription("");
    setRuleAlwaysApply(false);
    setRuleGlobs("");
    setRuleBody("");
    setShowRuleForm(true);
  };

  const openEditRule = (rule: DiscoveredRule) => {
    setEditingRulePath(rule.path);
    setRuleFilename(nbRuleFilename(rule.path));
    setRuleDescription(rule.description ?? "");
    setRuleAlwaysApply(rule.always_apply);
    setRuleGlobs(rule.globs.join(", "));
    setRuleBody(rule.body);
    setShowRuleForm(true);
  };

  const handleSaveRule = async (e: FormEvent) => {
    e.preventDefault();
    const filename = ruleFilename.trim();
    const body = ruleBody.trim();
    if (!filename || !body || savingRule) return;
    setSavingRule(true);
    try {
      await api.saveNbRule(projectId, {
        new: !editingRulePath,
        filename,
        description: ruleDescription,
        always_apply: ruleAlwaysApply,
        globs: ruleAlwaysApply ? "" : ruleGlobs,
        body: ruleBody,
      });
      resetRuleForm();
      await loadRules();
      if (testResult) {
        await runRuleTest(testResult.path);
      }
      notify("Rule saved", { tone: "success" });
    } catch (err) {
      const msg = `Could not save rule: ${errorText(err)}`;
      setError(msg);
      notify(msg, { tone: "danger" });
    } finally {
      setSavingRule(false);
    }
  };

  const pendingMemories = useMemo(
    () => memories.filter((item) => item.status === "pending_review"),
    [memories],
  );
  const activeMemories = useMemo(
    () =>
      memories
        .filter((item) => item.status === "active")
        .sort((a, b) => Number(b.pinned) - Number(a.pinned)),
    [memories],
  );
  const forgottenMemories = useMemo(
    () => memories.filter((item) => item.status === "forgotten"),
    [memories],
  );

  const matchLookup = useMemo(() => {
    const byId = new Map<string, RuleMatch>();
    const byPath = new Map<string, RuleMatch>();
    if (testResult) {
      for (const match of testResult.matches) {
        byId.set(match.rule.id, match);
        byPath.set(match.rule.path, match);
      }
    }
    return { byId, byPath };
  }, [testResult]);

  const sourceSummary = useMemo(
    () =>
      SOURCE_ORDER.filter((source) => sources[source] > 0)
        .map((source) => `${sources[source]} ${SOURCE_LABELS[source]}`)
        .join(" · "),
    [sources],
  );

  const refreshing = tab === "memory" ? memoriesLoading : rulesLoading;
  const memoryTabId = `${idPrefix}-memory-tab`;
  const rulesTabId = `${idPrefix}-rules-tab`;
  const memoryPanelId = `${idPrefix}-memory-panel`;
  const rulesPanelId = `${idPrefix}-rules-panel`;

  return (
    <section
      data-memory-rules-panel="true"
      aria-label="Memory and rules"
      className="min-w-0 space-y-2.5 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3 text-xs text-[var(--fg)]"
    >
      <div className="flex min-w-0 items-center gap-2">
        <div
          role="tablist"
          aria-label="Memory and rules"
          onKeyDown={moveBetweenTabs}
          className="nb-segmented-glass flex min-w-0 flex-1 gap-0.5 rounded-[10px] p-0.5"
        >
          <button
            id={memoryTabId}
            type="button"
            role="tab"
            data-memory-tab="true"
            aria-selected={tab === "memory"}
            aria-controls={memoryPanelId}
            tabIndex={tab === "memory" ? 0 : -1}
            onClick={() => setTab("memory")}
            className={`inline-flex min-h-8 min-w-0 flex-1 items-center justify-center gap-1.5 rounded-[8px] px-2.5 text-[11.5px] font-medium transition touch:min-h-11 ${
              tab === "memory"
                ? "nb-segmented-pill-active text-[var(--fg)]"
                : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
            }`}
          >
            <Brain className="h-3.5 w-3.5 shrink-0" />
            <span className="truncate">Memory</span>
            {counts.pending_review > 0 && (
              <span
                aria-label={`${counts.pending_review} waiting for your approval`}
                className="shrink-0 rounded-full bg-[var(--warning)]/18 px-1.5 py-0.5 tabular-nums text-[10px] font-semibold leading-none text-[var(--warning)]"
              >
                {counts.pending_review}
              </span>
            )}
          </button>
          <button
            id={rulesTabId}
            type="button"
            role="tab"
            data-rules-tab="true"
            aria-selected={tab === "rules"}
            aria-controls={rulesPanelId}
            tabIndex={tab === "rules" ? 0 : -1}
            onClick={() => setTab("rules")}
            className={`inline-flex min-h-8 min-w-0 flex-1 items-center justify-center gap-1.5 rounded-[8px] px-2.5 text-[11.5px] font-medium transition touch:min-h-11 ${
              tab === "rules"
                ? "nb-segmented-pill-active text-[var(--fg)]"
                : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
            }`}
          >
            <FileText className="h-3.5 w-3.5 shrink-0" />
            <span className="truncate">Rules</span>
            <span className="shrink-0 rounded-full bg-[var(--surface-active)] px-1.5 py-0.5 tabular-nums text-[10px] font-semibold leading-none text-[var(--fg-muted)]">
              {rules.length}
            </span>
          </button>
        </div>

        <Tooltip label={tab === "memory" ? "Reload memories" : "Reload rules"} side="bottom">
          <button
            type="button"
            data-memory-rules-refresh="true"
            aria-label={tab === "memory" ? "Reload memories" : "Reload rules"}
            onClick={() => void (tab === "memory" ? loadMemories() : loadRules())}
            className="nb-tool-btn"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${refreshing ? "motion-safe:animate-spin" : ""}`} />
          </button>
        </Tooltip>
      </div>

      {error && (
        <div
          role="alert"
          className="flex min-w-0 items-start gap-2 rounded-lg border border-[var(--danger)]/30 bg-[var(--danger)]/10 px-2.5 py-1.5 text-[11.5px] text-[var(--danger)]"
        >
          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{error}</span>
          <button
            type="button"
            aria-label="Dismiss error"
            onClick={() => setError(null)}
            className="nb-tool-btn"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {lastReply && (tab === "memory" ? lastReply.memories : lastReply.rules).length > 0 && (
        <details data-last-reply={tab} className="min-w-0 rounded-xl border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1.5 text-[11px]">
          <summary className="cursor-pointer py-1 text-[var(--fg-muted)] touch:py-3">
            Given to the agent for its last reply:{" "}
            {tab === "memory" ? count(lastReply.memories.length, "memory", "memories") : count(lastReply.rules.length, "rule", "rules")}
          </summary>
          <ul className="space-y-0.5 pb-1 text-[var(--fg-muted)] [overflow-wrap:anywhere]">
            {tab === "memory"
              ? lastReply.memories.map((memory) => <li key={memory.id}>{memory.title}</li>)
              : lastReply.rules.map((rule) => (
                  <li key={rule.path}>
                    <span className="font-mono text-[var(--fg)]">{rule.path}</span>: {rule.reason}
                    {!rule.in_full && ". Too long, so it only got the name"}
                  </li>
                ))}
          </ul>
        </details>
      )}

      {tab === "memory" && (
        <div
          id={memoryPanelId}
          role="tabpanel"
          aria-labelledby={memoryTabId}
          className="min-w-0 space-y-2.5"
        >
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <div className="relative min-w-[140px] flex-1">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-[var(--fg-subtle)]" />
              <input
                type="search"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                aria-label="Search memories"
                placeholder="Search memories"
                className={`${FIELD} h-8 w-full pl-8 pr-2.5 touch:min-h-11`}
              />
            </div>
            <label className="inline-flex min-h-8 shrink-0 cursor-pointer items-center gap-1.5 text-[11px] text-[var(--fg-muted)] touch:min-h-11">
              <input
                type="checkbox"
                checked={includeForgotten}
                onChange={(e) => setIncludeForgotten(e.target.checked)}
                aria-label="Include forgotten"
                className="h-3.5 w-3.5 rounded"
              />
              <span>Include forgotten</span>
            </label>
            <button
              type="button"
              data-memory-add="true"
              onClick={openAddMemory}
              className={`${PRIMARY} text-[11.5px]`}
            >
              <Plus className="h-3.5 w-3.5" />
              <span>Add memory</span>
            </button>
          </div>

          {showMemoryForm && (
            <form
              onSubmit={(e) => void handleSaveMemory(e)}
              aria-label={editingMemoryId ? "Edit memory" : "Add memory"}
              className="min-w-0 space-y-2 rounded-xl border border-[var(--border-strong)] bg-[var(--surface-elevated)] p-2.5"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-[11.5px] font-semibold text-[var(--fg)]">
                  {editingMemoryId ? "Edit memory" : "New memory"}
                </span>
                <button
                  type="button"
                  aria-label="Close memory form"
                  onClick={resetMemoryForm}
                  className="nb-tool-btn"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              </div>

              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                <div className="min-w-0 space-y-1">
                  <label htmlFor={`${idPrefix}-mem-scope`} className={LABEL}>
                    Goes for
                  </label>
                  <select
                    id={`${idPrefix}-mem-scope`}
                    aria-label="Memory scope"
                    value={memScope}
                    disabled={editingMemoryId !== null}
                    onChange={(e) => setMemScope(e.target.value as MemoryScope)}
                    className={`${FIELD} h-8 w-full disabled:opacity-60 touch:min-h-11`}
                  >
                    <option value="project">This project</option>
                    <option value="user">Every project</option>
                  </select>
                </div>
                <div className="min-w-0 space-y-1">
                  <label htmlFor={`${idPrefix}-mem-kind`} className={LABEL}>
                    Kind
                  </label>
                  <select
                    id={`${idPrefix}-mem-kind`}
                    aria-label="Memory kind"
                    value={memKind}
                    onChange={(e) => setMemKind(e.target.value as MemoryKind)}
                    className={`${FIELD} h-8 w-full touch:min-h-11`}
                  >
                    {(Object.keys(KIND_LABELS) as MemoryKind[]).map((kind) => (
                      <option key={kind} value={kind}>
                        {KIND_LABELS[kind]}
                      </option>
                    ))}
                  </select>
                </div>
              </div>

              <div className="min-w-0 space-y-1">
                <label htmlFor={`${idPrefix}-mem-title`} className={LABEL}>
                  Title
                </label>
                <input
                  id={`${idPrefix}-mem-title`}
                  aria-label="Memory title"
                  autoFocus
                  value={memTitle}
                  onChange={(e) => setMemTitle(e.target.value)}
                  placeholder="What it is about"
                  className={`${FIELD} h-8 w-full touch:min-h-11`}
                />
              </div>

              <div className="min-w-0 space-y-1">
                <label htmlFor={`${idPrefix}-mem-content`} className={LABEL}>
                  Content
                </label>
                <textarea
                  id={`${idPrefix}-mem-content`}
                  aria-label="Memory content"
                  rows={3}
                  value={memContent}
                  onChange={(e) => setMemContent(e.target.value)}
                  placeholder="What should agents remember?"
                  className={`${FIELD} w-full resize-y py-1.5`}
                />
              </div>

              <div className="min-w-0 space-y-1">
                <label htmlFor={`${idPrefix}-mem-globs`} className={LABEL}>
                  File patterns (optional)
                </label>
                <input
                  id={`${idPrefix}-mem-globs`}
                  aria-label="File patterns"
                  value={memGlobs}
                  onChange={(e) => setMemGlobs(e.target.value)}
                  placeholder="e.g. src/api/**, **/*.sql"
                  className={`${FIELD} h-8 w-full font-mono text-[11px] touch:min-h-11`}
                />
              </div>

              <label className="inline-flex min-h-8 cursor-pointer items-center gap-1.5 text-[11px] text-[var(--fg-muted)] touch:min-h-11">
                <input
                  type="checkbox"
                  checked={memPinned}
                  onChange={(e) => setMemPinned(e.target.checked)}
                  className="h-3.5 w-3.5 rounded"
                />
                <span>Tell agents in every chat, not only when it fits</span>
              </label>

              <div className="flex flex-wrap items-center justify-end gap-2 pt-1">
                <button type="button" onClick={resetMemoryForm} className={SECONDARY_BTN}>
                  Cancel
                </button>
                <button
                  type="submit"
                  data-memory-save="true"
                  disabled={!memTitle.trim() || !memContent.trim() || savingMemory}
                  className={`${PRIMARY} text-[11.5px]`}
                >
                  {savingMemory ? "Saving…" : "Save"}
                </button>
              </div>
            </form>
          )}

          {pendingMemories.length > 0 && (
            <div
              data-memory-pending="true"
              className="min-w-0 space-y-2 rounded-xl border border-[var(--warning)]/35 bg-[var(--warning)]/10 p-2.5"
            >
              <div className="flex items-center gap-1.5 text-[11.5px] font-semibold text-[var(--warning)]">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                <span>Waits for your approval</span>
                <span className="tabular-nums font-normal">({pendingMemories.length})</span>
              </div>
              <div className="space-y-2">
                {pendingMemories.map((item) => (
                  <MemoryRow
                    key={item.id}
                    item={item}
                    from={threads[item.source_thread_id ?? ""]}
                    busy={busyMemoryId === item.id}
                    onApprove={() =>
                      void runMemoryAction(
                        item.id,
                        "Could not approve memory",
                        () => api.updateMemory(item.id, { status: "active" }),
                        "Memory approved",
                      )
                    }
                    onEdit={() => openEditMemory(item)}
                    onForget={() =>
                      void runMemoryAction(
                        item.id,
                        "Could not forget memory",
                        () => api.forgetMemory(item.id),
                        "Memory forgotten",
                      )
                    }
                  />
                ))}
              </div>
            </div>
          )}

          <div className="min-w-0 space-y-2">
            {memoriesLoading && memories.length === 0 ? (
              <div role="status" className="py-5 text-center text-[11.5px] text-[var(--fg-subtle)]">
                Loading memories…
              </div>
            ) : activeMemories.length === 0 &&
              pendingMemories.length === 0 &&
              (!includeForgotten || forgottenMemories.length === 0) ? (
              <div className="rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-5 text-center text-[11.5px] text-[var(--fg-subtle)]">
                {query.trim() ? "No memories match your search." : "No saved memories yet."}
              </div>
            ) : (
              activeMemories.map((item) => (
                <MemoryRow
                  key={item.id}
                  item={item}
                  from={threads[item.source_thread_id ?? ""]}
                  busy={busyMemoryId === item.id}
                  onTogglePin={() =>
                    void runMemoryAction(
                      item.id,
                      "Could not update pin",
                      () => api.updateMemory(item.id, { pinned: !item.pinned }),
                    )
                  }
                  onEdit={() => openEditMemory(item)}
                  onForget={() =>
                    void runMemoryAction(
                      item.id,
                      "Could not forget memory",
                      () => api.forgetMemory(item.id),
                      "Memory forgotten",
                    )
                  }
                />
              ))
            )}
          </div>

          {includeForgotten && forgottenMemories.length > 0 && (
            <div className="min-w-0 space-y-2 border-t border-[var(--border)] pt-2.5">
              <div className="text-[11px] font-medium text-[var(--fg-subtle)]">
                Forgotten ({forgottenMemories.length})
              </div>
              <div className="space-y-2">
                {forgottenMemories.map((item) => (
                  <MemoryRow
                    key={item.id}
                    item={item}
                    from={threads[item.source_thread_id ?? ""]}
                    busy={busyMemoryId === item.id}
                    onRestore={() =>
                      void runMemoryAction(
                        item.id,
                        "Could not restore memory",
                        () => api.updateMemory(item.id, { status: "active" }),
                        "Memory restored",
                      )
                    }
                    onDelete={() =>
                      void runMemoryAction(
                        item.id,
                        "Could not delete memory",
                        () => api.deleteMemory(item.id),
                        "Memory deleted",
                      )
                    }
                  />
                ))}
              </div>
            </div>
          )}
        </div>
      )}

      {tab === "rules" && (
        <div
          id={rulesPanelId}
          role="tabpanel"
          aria-labelledby={rulesTabId}
          className="min-w-0 space-y-2.5"
        >
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void runRuleTest(testPath);
            }}
            className="min-w-0 space-y-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-2.5"
          >
            <div className="flex items-center gap-1.5 text-[11px] font-medium text-[var(--fg-muted)]">
              <FlaskConical className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
              <span>Which rules count for a file?</span>
            </div>
            <div className="flex min-w-0 flex-wrap items-center gap-1.5">
              <input
                value={testPath}
                onChange={(e) => setTestPath(e.target.value)}
                aria-label="Test path"
                placeholder="src/api/users.ts"
                className={`${FIELD} h-8 min-w-[140px] flex-1 font-mono text-[11px] touch:min-h-11`}
              />
              <button
                type="submit"
                data-rules-test-btn="true"
                disabled={!testPath.trim() || testingRules}
                className={`${PRIMARY} text-[11.5px]`}
              >
                {testingRules ? "Testing…" : "Test"}
              </button>
              {testResult && (
                <button
                  type="button"
                  aria-label="Clear test result"
                  onClick={() => setTestResult(null)}
                  className={SECONDARY_BTN}
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              )}
            </div>
            {testResult && (
              <div data-rules-test-summary="true" className="min-w-0 space-y-1 text-[11px]">
                <div className="text-[var(--fg-muted)] [overflow-wrap:anywhere]">
                  {testResult.matches.length === 0 ? (
                    <>
                      No rules match{" "}
                      <span className="font-mono text-[var(--fg)]">{testResult.path}</span>
                    </>
                  ) : (
                    <>
                      Matched <span className="tabular-nums font-semibold text-[var(--success)]">{testResult.matches.length}</span>{" "}
                      of <span className="tabular-nums">{rules.length}</span>{" "}
                      {rules.length === 1 ? "rule" : "rules"} for{" "}
                      <span className="font-mono text-[var(--fg)]">{testResult.path}</span>
                    </>
                  )}
                </div>
                {testResult.matches.length > 0 && (
                  <ul className="space-y-0.5 text-[10.5px] text-[var(--fg-muted)]">
                    {testResult.matches.map((match) => (
                      <li key={match.rule.id} className="[overflow-wrap:anywhere]">
                        <span className="font-mono text-[var(--fg)]">{match.rule.path}</span> —{" "}
                        <span className="text-[var(--success)]">{match.reason}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            )}
          </form>

          <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
            <span className="min-w-0 text-[11px] text-[var(--fg-subtle)] [overflow-wrap:anywhere]">
              {sourceSummary || "No rule files found yet"}
              {leftOut > 0 && (
                <span data-rules-left-out={leftOut} className="block text-[var(--warning)]">
                  {count(leftOut, "file is", "files are")} left out: too long, or too many files or patterns
                </span>
              )}
            </span>
            <button
              type="button"
              data-rules-new="true"
              onClick={openNewRule}
              className={`${PRIMARY} text-[11.5px]`}
            >
              <Plus className="h-3.5 w-3.5" />
              <span>New rule</span>
            </button>
          </div>

          {showRuleForm && (
            <form
              onSubmit={(e) => void handleSaveRule(e)}
              aria-label={editingRulePath ? "Edit rule" : "New rule"}
              className="min-w-0 space-y-2 rounded-xl border border-[var(--border-strong)] bg-[var(--surface-elevated)] p-2.5"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-[11.5px] font-semibold text-[var(--fg)]">
                  {editingRulePath ? `Edit ${nbRuleFilename(editingRulePath)}` : "New project rule"}
                </span>
                <button
                  type="button"
                  aria-label="Close rule form"
                  onClick={resetRuleForm}
                  className="nb-tool-btn"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              </div>

              <div className="min-w-0 space-y-1">
                <label htmlFor={`${idPrefix}-rule-filename`} className={LABEL}>
                  Filename in .nb/rules/
                </label>
                <input
                  id={`${idPrefix}-rule-filename`}
                  aria-label="Rule filename"
                  autoFocus={!editingRulePath}
                  value={ruleFilename}
                  disabled={editingRulePath !== null}
                  onChange={(e) => setRuleFilename(e.target.value)}
                  placeholder="ui.md"
                  className={`${FIELD} h-8 w-full font-mono text-[11px] disabled:opacity-60 touch:min-h-11`}
                />
              </div>

              <div className="min-w-0 space-y-1">
                <label htmlFor={`${idPrefix}-rule-desc`} className={LABEL}>
                  When agents need it
                </label>
                <input
                  id={`${idPrefix}-rule-desc`}
                  aria-label="Rule description"
                  value={ruleDescription}
                  onChange={(e) => setRuleDescription(e.target.value)}
                  placeholder="Changing how the page looks"
                  className={`${FIELD} h-8 w-full touch:min-h-11`}
                />
              </div>

              <label className="inline-flex min-h-8 cursor-pointer items-center gap-1.5 text-[11px] text-[var(--fg-muted)] touch:min-h-11">
                <input
                  type="checkbox"
                  checked={ruleAlwaysApply}
                  onChange={(e) => setRuleAlwaysApply(e.target.checked)}
                  className="h-3.5 w-3.5 rounded"
                />
                <span>Always apply</span>
              </label>

              <div className="min-w-0 space-y-1">
                <label htmlFor={`${idPrefix}-rule-globs`} className={LABEL}>
                  File patterns (comma-separated)
                </label>
                <input
                  id={`${idPrefix}-rule-globs`}
                  aria-label="Rule file patterns"
                  value={ruleGlobs}
                  disabled={ruleAlwaysApply}
                  onChange={(e) => setRuleGlobs(e.target.value)}
                  placeholder="**/*.sql, migrations/**"
                  className={`${FIELD} h-8 w-full font-mono text-[11px] disabled:opacity-50 touch:min-h-11`}
                />
              </div>

              <div className="min-w-0 space-y-1">
                <label htmlFor={`${idPrefix}-rule-body`} className={LABEL}>
                  Instructions
                </label>
                <textarea
                  id={`${idPrefix}-rule-body`}
                  aria-label="Rule instructions"
                  rows={5}
                  value={ruleBody}
                  onChange={(e) => setRuleBody(e.target.value)}
                  placeholder="Write the instructions agents should follow…"
                  className={`${FIELD} w-full resize-y py-1.5 font-mono text-[11px]`}
                />
              </div>

              <div className="flex flex-wrap items-center justify-end gap-2 pt-1">
                <button type="button" onClick={resetRuleForm} className={SECONDARY_BTN}>
                  Cancel
                </button>
                <button
                  type="submit"
                  data-rule-save="true"
                  disabled={!ruleFilename.trim() || !ruleBody.trim() || savingRule}
                  className={`${PRIMARY} text-[11.5px]`}
                >
                  {savingRule ? "Saving…" : "Save"}
                </button>
              </div>
            </form>
          )}

          <div className="min-w-0 space-y-2">
            {rulesLoading && rules.length === 0 ? (
              <div role="status" className="py-5 text-center text-[11.5px] text-[var(--fg-subtle)]">
                Loading rules…
              </div>
            ) : rules.length === 0 ? (
              <div className="rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-5 text-center text-[11.5px] text-[var(--fg-subtle)]">
                No rule files found in this project.
              </div>
            ) : (
              rules.map((rule) => {
                const match = testResult
                  ? (matchLookup.byId.get(rule.id) ?? matchLookup.byPath.get(rule.path) ?? null)
                  : undefined;
                return (
                  <RuleRow
                    key={rule.id}
                    rule={rule}
                    match={match}
                    expanded={expandedRuleId === rule.id}
                    onToggleExpand={() =>
                      setExpandedRuleId((prev) => (prev === rule.id ? null : rule.id))
                    }
                    onEdit={rule.editable ? () => openEditRule(rule) : undefined}
                  />
                );
              })
            )}
          </div>
        </div>
      )}
    </section>
  );
}

function MemoryRow({
  item,
  from,
  busy,
  onApprove,
  onTogglePin,
  onEdit,
  onForget,
  onRestore,
  onDelete,
}: {
  item: MemoryItem;
  /** The title of the thread it comes from. */
  from?: string;
  busy: boolean;
  onApprove?: () => void;
  onTogglePin?: () => void;
  onEdit?: () => void;
  onForget?: () => void;
  onRestore?: () => void;
  onDelete?: () => void;
}) {
  const forgotten = item.status === "forgotten";
  return (
    <article
      data-memory-row={item.id}
      data-memory-status={item.status}
      data-memory-pinned={item.pinned ? "true" : "false"}
      className={`min-w-0 space-y-1.5 rounded-xl border p-2.5 ${
        forgotten
          ? "border-[var(--border)] bg-[var(--bg)] opacity-65"
          : item.status === "pending_review"
            ? "border-[var(--warning)]/30 bg-[var(--surface)]"
            : item.pinned
              ? "border-[var(--accent)]/40 bg-[var(--bg)]"
              : "border-[var(--border)] bg-[var(--bg)]"
      }`}
    >
      <div className="flex min-w-0 items-start justify-between gap-2">
        <div className="min-w-0 flex-1 space-y-1">
          <div className="text-[12px] font-semibold text-[var(--fg)] [overflow-wrap:anywhere]">
            {item.title}
          </div>
          {item.content.replace(/[.!]+$/, "") !== item.title && (
            <p className="whitespace-pre-wrap text-[11.5px] leading-relaxed text-[var(--fg-muted)] [overflow-wrap:anywhere]">
              {item.content}
            </p>
          )}
          {(item.by_agent || item.source_thread_id) && (
            <p data-memory-from={item.by_agent ? "agent" : "person"} className="text-[11px] text-[var(--fg-subtle)] [overflow-wrap:anywhere]">
              {item.by_agent ? "Suggested by an agent" : "From your message"}
              {from && ` in ${from}`}
            </p>
          )}
        </div>
        {onTogglePin && (
          <Tooltip label={item.pinned ? "Unpin memory" : "Pin memory"} side="left">
            <button
              type="button"
              data-memory-pin={item.id}
              aria-label={item.pinned ? `Unpin ${item.title}` : `Pin ${item.title}`}
              aria-pressed={item.pinned}
              disabled={busy}
              onClick={onTogglePin}
              className={`nb-tool-btn shrink-0 ${item.pinned ? "bg-[var(--accent-soft)] text-[var(--accent)]" : ""}`}
            >
              {item.pinned ? <PinOff className="h-3.5 w-3.5" /> : <Pin className="h-3.5 w-3.5" />}
            </button>
          </Tooltip>
        )}
      </div>

      <div className="flex min-w-0 flex-wrap items-center gap-1.5">
        <span className={`${BADGE_BASE} bg-[var(--surface-active)] text-[var(--fg-muted)]`}>
          {item.scope === "project" ? (
            <Folder className="h-2.5 w-2.5 shrink-0" />
          ) : (
            <User className="h-2.5 w-2.5 shrink-0" />
          )}
          {SCOPE_LABELS[item.scope]}
        </span>
        <span className={`${BADGE_BASE} bg-[var(--accent-soft)] text-[var(--accent)]`}>
          {KIND_LABELS[item.kind]}
        </span>
        {item.globs && (
          <span className={`${BADGE_BASE} bg-[var(--surface-elevated)] font-mono text-[var(--fg-muted)]`}>
            {item.globs}
          </span>
        )}
        {item.pinned && (
          <span className={`${BADGE_BASE} bg-[var(--accent-soft)] text-[var(--accent)]`}>
            <Pin className="h-2.5 w-2.5 shrink-0" />
            Pinned
          </span>
        )}
        {item.helped_count > 0 && (
          <span className="tabular-nums text-[10.5px] text-[var(--fg-subtle)]">
            {item.helped_count === 1 ? "Used once" : `Used ${item.helped_count} times`}
          </span>
        )}
      </div>

      <div className="flex min-w-0 flex-wrap items-center gap-1.5 pt-0.5">
        {onApprove && (
          <button
            type="button"
            data-memory-approve={item.id}
            aria-label={`Approve ${item.title}`}
            disabled={busy}
            onClick={onApprove}
            className={`${PRIMARY} text-[11px]`}
          >
            <Check className="h-3 w-3" />
            <span>Approve</span>
          </button>
        )}
        {onEdit && (
          <button
            type="button"
            aria-label={`Edit ${item.title}`}
            disabled={busy}
            onClick={onEdit}
            className={SECONDARY_BTN}
          >
            <Pencil className="h-3 w-3" />
            <span>Edit</span>
          </button>
        )}
        {onForget && (
          <button
            type="button"
            data-memory-forget={item.id}
            aria-label={`Forget ${item.title}`}
            disabled={busy}
            onClick={onForget}
            className={SECONDARY_BTN}
          >
            <EyeOff className="h-3 w-3" />
            <span>Forget</span>
          </button>
        )}
        {onRestore && (
          <button
            type="button"
            data-memory-restore={item.id}
            aria-label={`Restore ${item.title}`}
            disabled={busy}
            onClick={onRestore}
            className={SECONDARY_BTN}
          >
            <RotateCcw className="h-3 w-3" />
            <span>Restore</span>
          </button>
        )}
        {onDelete && (
          <button
            type="button"
            data-memory-delete={item.id}
            aria-label={`Delete ${item.title}`}
            disabled={busy}
            onClick={onDelete}
            className={`${SECONDARY_BTN} text-[var(--danger)] hover:text-[var(--danger)]`}
          >
            <Trash2 className="h-3 w-3" />
            <span>Delete</span>
          </button>
        )}
      </div>
    </article>
  );
}

function RuleRow({
  rule,
  match,
  expanded,
  onToggleExpand,
  onEdit,
}: {
  rule: DiscoveredRule;
  /** `undefined` when no test is active, `null` when tested and did not match. */
  match: RuleMatch | null | undefined;
  expanded: boolean;
  onToggleExpand: () => void;
  onEdit?: () => void;
}) {
  const scopeText =
    rule.scope === "always"
      ? "Always"
      : rule.scope === "glob"
        ? rule.globs.length > 0
          ? rule.globs.join(", ")
          : "Some files"
        : rule.description
          ? "When it fits"
          : "Only when named";

  const scopeTone =
    rule.scope === "always"
      ? "bg-[var(--accent-soft)] text-[var(--accent)]"
      : rule.scope === "glob"
        ? "bg-[var(--warning)]/14 text-[var(--warning)]"
        : "bg-[var(--surface-active)] text-[var(--fg-muted)]";

  return (
    <article
      data-rule-row={rule.path}
      data-rule-match={match === undefined ? undefined : match ? "true" : "false"}
      className={`min-w-0 space-y-1.5 rounded-xl border p-2.5 transition-opacity ${
        match
          ? "border-[var(--success)]/45 bg-[var(--success)]/10"
          : match === null
            ? "border-[var(--border)] bg-[var(--bg)] opacity-60"
            : "border-[var(--border)] bg-[var(--bg)]"
      }`}
    >
      <div className="flex min-w-0 items-start gap-2">
        <button
          type="button"
          aria-expanded={expanded}
          aria-label={`${expanded ? "Hide" : "Show"} ${rule.path}`}
          onClick={onToggleExpand}
          className="flex min-h-8 min-w-0 flex-1 items-start gap-1.5 rounded-lg text-left transition hover:text-[var(--fg)] touch:min-h-11"
        >
          {expanded ? (
            <ChevronDown className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
          ) : (
            <ChevronRight className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
          )}
          <span className="min-w-0 flex-1 space-y-0.5">
            <span className="block font-mono text-[11px] font-semibold text-[var(--fg)] [overflow-wrap:anywhere]">
              {rule.path}
            </span>
            {rule.description && (
              <span className="block text-[11px] text-[var(--fg-muted)] [overflow-wrap:anywhere]">
                {rule.description}
              </span>
            )}
          </span>
        </button>

        {onEdit && (
          <button
            type="button"
            aria-label={`Edit ${rule.path}`}
            onClick={onEdit}
            className={SECONDARY_BTN}
          >
            <Pencil className="h-3 w-3" />
            <span>Edit</span>
          </button>
        )}
      </div>

      <div className="flex min-w-0 flex-wrap items-center gap-1.5">
        <span className={`${BADGE_BASE} bg-[var(--surface-active)] text-[var(--fg-muted)]`}>
          {SOURCE_LABELS[rule.source]}
        </span>
        <span className={`${BADGE_BASE} ${scopeTone}`}>{scopeText}</span>
        {match && (
          <span className={`${BADGE_BASE} bg-[var(--success)]/16 text-[var(--success)]`}>
            <Check className="h-2.5 w-2.5 shrink-0" />
            Matches
          </span>
        )}
        {match === null && (
          <span className={`${BADGE_BASE} bg-[var(--surface-active)] text-[var(--fg-subtle)]`}>
            No match
          </span>
        )}
      </div>

      {match && (
        <div className="text-[11px] text-[var(--success)] [overflow-wrap:anywhere]">
          {match.reason}
        </div>
      )}

      {expanded && (
        <pre className="max-h-56 max-w-full overflow-x-auto overflow-y-auto whitespace-pre-wrap rounded-lg border border-[var(--border)] bg-[var(--surface)] p-2 font-mono text-[11px] leading-relaxed text-[var(--fg-muted)] [overflow-wrap:anywhere]">
          {rule.body || rule.raw_content || "(Empty rule file)"}
        </pre>
      )}
    </article>
  );
}
