import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApiError, errorText, jsonFetch } from "../api";

/** A review began or ended, or a finding changed, here or in another window. */
export const REVIEWS_CHANGED = "nb-code-reviews-changed";

export type ReviewSeverity = "critical" | "high" | "medium" | "low";
export type ReviewCategory = "bug" | "security" | "perf" | "correctness" | "maintainability";
export type FindingStatus = "open" | "fixed" | "dismissed";
export type ReviewTargetKind = "uncommitted" | "branch" | "pr";

export interface ReviewFinding {
  id: string;
  review_id: string;
  project_id: string;
  head_sha: string;
  fingerprint: string;
  file: string;
  start_line: number;
  end_line: number;
  severity: ReviewSeverity;
  category: ReviewCategory;
  confidence: number;
  title: string;
  explanation: string;
  suggested_patch: string | null;
  status: FindingStatus;
  pr_url: string | null;
  posted_at: string | null;
  created_at: string;
  updated_at: string;
}

export interface CodeReview {
  id: string;
  project_id: string;
  thread_id: string | null;
  target_kind: ReviewTargetKind;
  target_ref: string;
  head_sha: string;
  status: string;
  summary: string;
  filtered_nits: number;
  /** Changed files the model didn't get whole, because they were too long. */
  left_out: number;
  model: string;
  error: string | null;
  created_at: string;
  findings: ReviewFinding[];
}

export interface Reviewer {
  provider_id: string;
  model: string;
}

export interface ProjectReviewSettings {
  auto_review_before_pr: boolean;
  /** Chosen for pull requests, copies of them and reviews that start by themselves. Without one it is the usual model. */
  reviewer: Reviewer | null;
  /** The models that may do those, because they answer without tools. */
  choices: { provider_id: string; name: string; models: string[] }[];
  usual_is_allowed: boolean;
  /** What was asked about is only for those models. */
  is_strict: boolean;
}

export interface RunReviewRequest {
  target: ReviewTargetKind;
  thread_id?: string;
  pr_url?: string;
  base?: string;
}

export interface ListReviewsParams {
  /** Empty for the project's own folder. */
  thread_id?: string;
  target?: ReviewTargetKind;
  pr_url?: string;
}

export interface FixFindingResponse {
  ok: boolean;
  queued: boolean;
  thread_id: string;
  finding: ReviewFinding;
}

export interface PostFindingToPrResponse {
  ok: boolean;
  pr_url: string;
  finding: ReviewFinding;
}

export interface SettingsScope {
  threadId?: string | null;
  target?: ReviewTargetKind;
}

const settingsPath = (projectId: string, { threadId, target }: SettingsScope) => {
  const query = new URLSearchParams({ ...(threadId ? { thread_id: threadId } : {}), ...(target ? { target } : {}) });
  return `/api/projects/${encodeURIComponent(projectId)}/reviews/settings?${query}`;
};

export const aiReviewApi = {
  runReview: (projectId: string, body: RunReviewRequest) =>
    jsonFetch<{ review: CodeReview; deduped_count: number }>(
      `/api/projects/${encodeURIComponent(projectId)}/reviews`,
      { method: "POST", body: JSON.stringify(body) },
    ),

  listReviews: (projectId: string, params: ListReviewsParams = {}) => {
    const query = new URLSearchParams();
    if (params.thread_id !== undefined) query.set("thread_id", params.thread_id);
    if (params.target) query.set("target", params.target);
    if (params.pr_url) query.set("pr_url", params.pr_url);
    query.set("limit", "5");
    return jsonFetch<{ reviews: CodeReview[] }>(
      `/api/projects/${encodeURIComponent(projectId)}/reviews?${query}`,
    );
  },

  getSettings: (projectId: string, of: SettingsScope) => jsonFetch<ProjectReviewSettings>(settingsPath(projectId, of)),

  setSettings: (projectId: string, of: SettingsScope, change: { auto_review_before_pr?: boolean; reviewer?: Reviewer }) =>
    jsonFetch<ProjectReviewSettings>(settingsPath(projectId, of), { method: "PATCH", body: JSON.stringify(change) }),

  updateFindingStatus: (id: string, status: FindingStatus) =>
    jsonFetch<{ finding: ReviewFinding }>(
      `/api/reviews/findings/${encodeURIComponent(id)}`,
      { method: "PATCH", body: JSON.stringify({ status }) },
    ),

  fixFinding: (id: string, threadId?: string) =>
    jsonFetch<FixFindingResponse>(
      `/api/reviews/findings/${encodeURIComponent(id)}/fix`,
      {
        method: "POST",
        body: JSON.stringify(threadId ? { thread_id: threadId } : {}),
      },
    ),

  postFindingToPr: (id: string, prUrl?: string) =>
    jsonFetch<PostFindingToPrResponse>(
      `/api/reviews/findings/${encodeURIComponent(id)}/post-to-pr`,
      {
        method: "POST",
        body: JSON.stringify({
          ...(prUrl ? { pr_url: prUrl } : {}),
          confirmed: true,
        }),
      },
    ),
};

const SEVERITY_RANK: Record<ReviewSeverity, number> = {
  critical: 0,
  high: 1,
  medium: 2,
  low: 3,
};

const SEVERITY_LABELS: Record<ReviewSeverity, string> = {
  critical: "Critical",
  high: "High",
  medium: "Medium",
  low: "Low",
};

const CATEGORY_LABELS: Record<ReviewCategory, string> = {
  bug: "Bug",
  security: "Security",
  perf: "Perf",
  correctness: "Correctness",
  maintainability: "Maintainability",
};

const SUMMARY_ORDER: ReviewCategory[] = ["bug", "security", "perf", "correctness", "maintainability"];

export function normalizePath(path: string): string {
  return path.replace(/\\/g, "/").replace(/^(?:\.\/)+/, "");
}

export function severityLabel(severity: ReviewSeverity): string {
  return SEVERITY_LABELS[severity] ?? severity;
}

export function categoryLabel(category: ReviewCategory): string {
  return CATEGORY_LABELS[category] ?? category;
}

export function severityRank(severity: ReviewSeverity): number {
  return SEVERITY_RANK[severity] ?? SEVERITY_RANK.low;
}

export function findingLineLabel(finding: Pick<ReviewFinding, "start_line" | "end_line">): string {
  if (!finding.start_line || finding.start_line === finding.end_line) return `L${finding.end_line}`;
  return `L${finding.start_line}–${finding.end_line}`;
}

export function sortFindings(findings: ReviewFinding[]): ReviewFinding[] {
  return [...findings].sort((a, b) => {
    const rankDiff = severityRank(a.severity) - severityRank(b.severity);
    if (rankDiff !== 0) return rankDiff;
    const fileDiff = normalizePath(a.file).localeCompare(normalizePath(b.file));
    if (fileDiff !== 0) return fileDiff;
    if (a.start_line !== b.start_line) return a.start_line - b.start_line;
    return a.end_line - b.end_line;
  });
}

export function nextFindingIndex(current: number, total: number, dir: 1 | -1): number {
  if (total <= 0) return -1;
  if (current < 0 || current >= total) return dir === 1 ? 0 : total - 1;
  return (current + dir + total) % total;
}

export function findingsForLine(findings: ReviewFinding[], file: string, line: number): ReviewFinding[] {
  const target = normalizePath(file);
  return findings.filter((finding) => normalizePath(finding.file) === target && finding.end_line === line);
}

export function summarizeReviewFindings(findings: ReviewFinding[], filteredNits = 0): string {
  const open = findings.filter((finding) => finding.status === "open");
  if (open.length === 0) return findings.length > 0 ? "No open issues" : "No issues found";

  const counts = new Map<ReviewCategory, number>();
  for (const finding of open) {
    counts.set(finding.category, (counts.get(finding.category) ?? 0) + 1);
  }

  const parts: string[] = [];
  for (const category of SUMMARY_ORDER) {
    const count = counts.get(category) ?? 0;
    if (count === 0) continue;
    if (category === "bug") parts.push(`${count} ${count === 1 ? "bug" : "bugs"}`);
    else parts.push(`${count} ${category}`);
  }
  const nits = Math.max(0, filteredNits);
  parts.push(`${nits} ${nits === 1 ? "nit" : "nits"}`);
  return parts.join(" · ");
}

export function isTypingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target.isContentEditable;
}

export interface UseCodeReviewOptions {
  projectId: string;
  threadId?: string;
  target: ReviewTargetKind;
  prUrl?: string;
  base?: string;
}

export function useCodeReview({ projectId, threadId, target, prUrl, base }: UseCodeReviewOptions) {
  const scopeKey = `${projectId}\0${threadId ?? ""}\0${target}\0${prUrl ?? ""}`;
  const scopeRef = useRef(scopeKey);
  const loadSeqRef = useRef(0);
  const activeIndexRef = useRef(-1);

  const [review, setReview] = useState<CodeReview | null>(null);
  const [asking, setAsking] = useState(false);
  /** One that somebody else started, or that was running when this was opened. */
  const [elsewhere, setElsewhere] = useState(false);
  /** A failure is told once, not again with everything that is read later. */
  const toldRef = useRef("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busyId, setBusyId] = useState<string | null>(null);
  const [activeIndex, setActiveIndexState] = useState(-1);
  const [settings, setSettings] = useState<ProjectReviewSettings | null>(null);

  const setActiveIndex = useCallback((next: number) => {
    activeIndexRef.current = next;
    setActiveIndexState(next);
  }, []);

  const reload = useCallback(async () => {
    const reqScope = scopeKey;
    const reqId = ++loadSeqRef.current;
    try {
      const res = await aiReviewApi.listReviews(projectId, {
        // A pull request is the same in every thread.
        thread_id: target === "pr" ? undefined : threadId ?? "",
        target,
        pr_url: prUrl,
      });
      if (scopeRef.current !== reqScope || loadSeqRef.current !== reqId) return;
      const latest = res.reviews[0];
      setElsewhere(latest?.status === "running");
      // A review that failed doesn't hide what the one before it found.
      setReview(res.reviews.find((it) => it.status === "completed") ?? null);
      if (latest?.status === "failed" && latest.error && toldRef.current !== latest.id) {
        toldRef.current = latest.id;
        setError(latest.error);
      }
    } catch (err) {
      if (scopeRef.current !== reqScope || loadSeqRef.current !== reqId) return;
      // Older daemons don't serve review routes yet; keep passive initial load quiet.
      if (!(err instanceof ApiError && err.missingRoute)) {
        setError(errorText(err));
      }
    }
  }, [projectId, threadId, target, prUrl, scopeKey]);

  useEffect(() => {
    scopeRef.current = scopeKey;
    setReview(null);
    setError("");
    setNotice("");
    setAsking(false);
    setElsewhere(false);
    setBusyId(null);
    setActiveIndex(-1);
    void reload();
    const onChange = (e: Event) => {
      if ((e as CustomEvent<{ projectId?: string }>).detail?.projectId === projectId) void reload();
    };
    window.addEventListener(REVIEWS_CHANGED, onChange);
    return () => window.removeEventListener(REVIEWS_CHANGED, onChange);
  }, [scopeKey, projectId, reload, setActiveIndex]);

  useEffect(() => {
    let current = true;
    setSettings(null);
    aiReviewApi.getSettings(projectId, { threadId, target }).then((next) => current && setSettings(next), () => {});
    return () => {
      current = false;
    };
  }, [projectId, threadId, target]);

  const chooseReviewer = useCallback(
    async (reviewer: Reviewer) => {
      const reqScope = scopeKey;
      setError("");
      try {
        const next = await aiReviewApi.setSettings(projectId, { threadId, target }, { reviewer });
        if (scopeRef.current === reqScope) setSettings(next);
      } catch (err) {
        if (scopeRef.current === reqScope) setError(errorText(err));
      }
    },
    [projectId, threadId, target, scopeKey],
  );

  // The end of it is told as well, but not to a page that wasn't connected at that moment.
  useEffect(() => {
    if (!elsewhere) return;
    const timer = window.setInterval(() => void reload(), 5000);
    return () => window.clearInterval(timer);
  }, [elsewhere, reload]);

  const findings = useMemo(() => sortFindings(review?.findings ?? []), [review]);
  const openFindings = useMemo(() => findings.filter((finding) => finding.status === "open"), [findings]);

  useEffect(() => {
    if (openFindings.length === 0) {
      if (activeIndexRef.current !== -1) setActiveIndex(-1);
    } else if (activeIndexRef.current >= openFindings.length) {
      setActiveIndex(openFindings.length - 1);
    }
  }, [openFindings.length, setActiveIndex]);

  const replaceFinding = useCallback((updated: ReviewFinding) => {
    setReview((prev) => {
      if (!prev) return prev;
      return {
        ...prev,
        findings: prev.findings.map((finding) => (finding.id === updated.id ? updated : finding)),
      };
    });
  }, []);

  const runReview = useCallback(async () => {
    const reqScope = scopeKey;
    setAsking(true);
    setError("");
    setNotice("");
    try {
      const res = await aiReviewApi.runReview(projectId, {
        target,
        ...(threadId ? { thread_id: threadId } : {}),
        ...(prUrl ? { pr_url: prUrl } : {}),
        ...(base ? { base } : {}),
      });
      if (scopeRef.current !== reqScope) return;
      setReview(res.review);
      setElsewhere(false);
      setActiveIndex(-1);
    } catch (err) {
      if (scopeRef.current === reqScope) setError(errorText(err));
    } finally {
      if (scopeRef.current === reqScope) setAsking(false);
    }
  }, [projectId, threadId, target, prUrl, base, scopeKey, setActiveIndex]);

  const setFindingStatus = useCallback(
    async (id: string, status: FindingStatus, doneMessage: string) => {
      const reqScope = scopeKey;
      setBusyId(id);
      setError("");
      try {
        const res = await aiReviewApi.updateFindingStatus(id, status);
        if (scopeRef.current !== reqScope) return null;
        replaceFinding(res.finding);
        setNotice(doneMessage);
        return res.finding;
      } catch (err) {
        if (scopeRef.current === reqScope) setError(errorText(err));
        return null;
      } finally {
        if (scopeRef.current === reqScope) setBusyId(null);
      }
    },
    [replaceFinding, scopeKey],
  );

  const dismissFinding = useCallback(
    (id: string) => setFindingStatus(id, "dismissed", "Finding dismissed"),
    [setFindingStatus],
  );

  const reopenFinding = useCallback(
    (id: string) => setFindingStatus(id, "open", "Finding reopened"),
    [setFindingStatus],
  );

  const fixFinding = useCallback(
    async (id: string) => {
      const reqScope = scopeKey;
      setBusyId(id);
      setError("");
      try {
        const res = await aiReviewApi.fixFinding(id, threadId);
        if (scopeRef.current !== reqScope) return null;
        replaceFinding(res.finding);
        setNotice(res.queued ? "The chat fixes it after this reply." : "The chat is fixing it.");
        return res;
      } catch (err) {
        if (scopeRef.current === reqScope) setError(errorText(err));
        return null;
      } finally {
        if (scopeRef.current === reqScope) setBusyId(null);
      }
    },
    [threadId, replaceFinding, scopeKey],
  );

  const postFindingToPr = useCallback(
    async (id: string, overridePrUrl?: string) => {
      const reqScope = scopeKey;
      setBusyId(id);
      setError("");
      try {
        const res = await aiReviewApi.postFindingToPr(id, overridePrUrl ?? prUrl);
        if (scopeRef.current !== reqScope) return null;
        replaceFinding(res.finding);
        setNotice("Posted to the pull request");
        return res;
      } catch (err) {
        if (scopeRef.current === reqScope) setError(errorText(err));
        return null;
      } finally {
        if (scopeRef.current === reqScope) setBusyId(null);
      }
    },
    [prUrl, replaceFinding, scopeKey],
  );

  const stepFinding = useCallback(
    (dir: 1 | -1): ReviewFinding | null => {
      const next = nextFindingIndex(activeIndexRef.current, openFindings.length, dir);
      if (next < 0) return null;
      setActiveIndex(next);
      return openFindings[next] ?? null;
    },
    [openFindings, setActiveIndex],
  );

  const clearError = useCallback(() => setError(""), []);
  const clearNotice = useCallback(() => setNotice(""), []);

  return {
    review,
    settings,
    chooseReviewer,
    findings,
    openFindings,
    running: asking || elsewhere,
    error,
    notice,
    busyId,
    activeIndex,
    stepFinding,
    runReview,
    dismissFinding,
    reopenFinding,
    fixFinding,
    postFindingToPr,
    clearError,
    clearNotice,
  };
}
