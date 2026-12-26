import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ExternalLink, GitPullRequest, Loader2, ShieldCheck, Sparkles, X } from "lucide-react";
import { api, errorText } from "../api";
import { useModalDialog } from "../hooks/useModalDialog";
import { aiReviewApi, type ProjectReviewSettings } from "../review/aiReview";
import { ReviewerSelect } from "./CodeReviewPanel";
import type { PullRequestDraft, PullRequestResult } from "../types";
import { siteOf } from "../pulls/pulls";

export interface PullRequestForm {
  title: string;
  body: string;
  /** Empty until the repository's own default is known. */
  base: string;
  draft: boolean;
}

const FIELD =
  "w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1.5 text-[12.5px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none";
const SECONDARY =
  "inline-flex h-8 items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 text-[12px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)] disabled:opacity-45";

export function PullRequestDialog({
  projectId,
  threadId,
  branch,
  uncommitted,
  form,
  onForm,
  onCreated,
  onClose,
}: {
  projectId: string;
  threadId?: string;
  branch: string;
  /** Changed files that aren't part of any commit yet. */
  uncommitted: number;
  form: PullRequestForm;
  onForm: (change: Partial<PullRequestForm>) => void;
  onCreated: (url: string | null) => void;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState<"write" | "review" | "create" | null>(null);
  const [writtenBy, setWrittenBy] = useState<string | null>(null);
  const [review, setReview] = useState<PullRequestDraft["critic"] | "none">(null);
  const [error, setError] = useState("");
  const [result, setResult] = useState<PullRequestResult | null>(null);
  // Everything in a thread's own worktree is that thread's work. A project folder can hold other things.
  const [commitFirst, setCommitFirst] = useState(Boolean(threadId));
  const [committed, setCommitted] = useState(false);
  const [reviews, setReviews] = useState<ProjectReviewSettings | null>(null);
  const [savingReviews, setSavingReviews] = useState(false);
  const titleRef = useRef<HTMLInputElement>(null);
  const dialogRef = useModalDialog({ onClose, initialFocusRef: titleRef });

  useEffect(() => {
    let current = true;
    aiReviewApi
      .getSettings(projectId, { threadId })
      .then((res) => {
        if (current) setReviews(res);
      })
      .catch(() => {});
    return () => {
      current = false;
    };
  }, [projectId, threadId]);

  const saveReviews = (change: Parameters<typeof aiReviewApi.setSettings>[2]) => {
    setSavingReviews(true);
    aiReviewApi
      .setSettings(projectId, { threadId }, change)
      .then(setReviews)
      .catch((err) => setError(errorText(err)))
      .finally(() => setSavingReviews(false));
  };

  const needsBase = !form.base;
  useEffect(() => {
    if (!needsBase) return;
    let current = true;
    api
      .gitBranches(projectId, threadId)
      .then(({ default_branch }) => {
        if (current && default_branch) onForm({ base: default_branch });
      })
      .catch(() => {}); // The field stays empty and asks for a name.
    return () => {
      current = false;
    };
  }, [projectId, threadId]); // eslint-disable-line react-hooks/exhaustive-deps

  const run = async (kind: "write" | "review" | "create", work: () => Promise<void>) => {
    if (busy) return;
    setBusy(kind);
    setError("");
    try {
      await work();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(null);
    }
  };

  const write = () =>
    run("write", async () => {
      const text = await api.pullRequestDraft(projectId, form.base, false, threadId);
      onForm({ title: text.title, body: text.body, base: text.base_branch });
      setWrittenBy(text.model ? "Written by your local model. Check it before you send it." : "Filled in from your commit messages.");
    });

  const askForReview = () =>
    run("review", async () => {
      const { critic } = await api.pullRequestDraft(projectId, form.base, true, threadId);
      setReview(critic ?? "none");
    });

  const create = () =>
    run("create", async () => {
      if (commitFirst && uncommitted > 0 && !committed) {
        await api.gitStage(projectId, [], threadId);
        await api.gitCommit(projectId, form.title.trim(), threadId);
        setCommitted(true); // A second try after a failed push has nothing left to commit.
      }
      const answer = await api.createPullRequest(
        projectId,
        { title: form.title.trim(), body: form.body.trim(), base: form.base.trim(), draft: form.draft },
        threadId,
      );
      setResult(answer);
      if (answer.ok) onCreated(answer.url ?? null);
      else setError(answer.output);
    });

  const passed = review && review !== "none" && /^(pass|ok|approved)$/i.test(review.verdict);

  return createPortal(
    <div
      className="nb-overlay z-[90] flex items-center justify-center p-3"
      onMouseDown={(e) => e.target === e.currentTarget && onClose()}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="nb-pr-heading"
        data-diff-pr-popover="true"
        tabIndex={-1}
        style={{ boxShadow: "var(--shadow-popover)" }}
        className="nb-pop flex max-h-full w-full max-w-[520px] flex-col overflow-hidden rounded-2xl border border-[var(--border-strong)] bg-[var(--surface-modal)] text-[12.5px] text-[var(--fg)] focus:outline-none"
      >
        <header className="flex items-center gap-2 border-b border-[var(--border)] px-4 py-3">
          <GitPullRequest className="h-4 w-4 text-[var(--accent)]" />
          <h2 id="nb-pr-heading" className="flex-1 text-[14px] font-semibold">
            Open a pull request
          </h2>
          <button type="button" aria-label="Close" title="Close" onClick={onClose} className="nb-tool-btn">
            <X className="h-4 w-4" />
          </button>
        </header>

        {result?.ok ? (
          <div data-diff-pr-result="true" role="status" className="space-y-3 px-4 py-5">
            <p className="font-medium text-[var(--success)]">Your pull request is open.</p>
            {result.review_note && (
              <p data-pr-review-note="true" className="rounded-lg border border-[var(--warning)]/35 bg-[var(--warning)]/10 px-3 py-2 whitespace-pre-wrap break-words">
                {result.review_note}
              </p>
            )}
            {result.url && (
              <a
                href={result.url}
                target="_blank"
                rel="noopener noreferrer"
                className="inline-flex max-w-full items-center gap-1.5 text-[var(--accent)] underline underline-offset-2"
              >
                <span className="truncate font-mono text-[12px]">{result.url}</span>
                <ExternalLink className="h-3.5 w-3.5 shrink-0" />
              </a>
            )}
            <div className="flex justify-end">
              <button type="button" onClick={onClose} className="h-8 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)]">
                Done
              </button>
            </div>
          </div>
        ) : (
          <form
            className="flex min-h-0 flex-col"
            onSubmit={(e) => {
              e.preventDefault();
              void create();
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && form.title.trim()) {
                e.preventDefault();
                void create();
              }
            }}
          >
            <div className="min-h-0 space-y-3 overflow-y-auto px-4 py-3">
              <p className="text-[var(--fg-muted)]">
                Pushes <code className="font-mono text-[12px] text-[var(--fg)]">{branch}</code> to GitHub and asks to merge its commits.
              </p>

              <div className="flex flex-wrap gap-1.5">
                <button type="button" data-diff-pr-autodraft="true" disabled={busy !== null} onClick={() => void write()} className={SECONDARY}>
                  {busy === "write" ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Sparkles className="h-3.5 w-3.5 text-[var(--accent)]" />}
                  Write it for me
                </button>
                <button type="button" data-diff-pr-critic="true" disabled={busy !== null} onClick={() => void askForReview()} className={SECONDARY}>
                  {busy === "review" ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <ShieldCheck className="h-3.5 w-3.5" />}
                  Review with a second model
                </button>
              </div>
              {writtenBy && <p className="text-[11.5px] text-[var(--fg-muted)]">{writtenBy}</p>}

              {review && (
                <div
                  data-diff-pr-critic-badge="true"
                  role="status"
                  className={`rounded-lg border px-3 py-2 text-[12px] ${
                    passed ? "border-[var(--success)]/35 bg-[var(--success)]/10" : "border-[var(--warning)]/35 bg-[var(--warning)]/10"
                  }`}
                >
                  {review === "none" ? (
                    "Nothing was reviewed: no reviewing model answered on this computer."
                  ) : (
                    <>
                      <p className="font-medium">{passed ? "The reviewer found nothing that should stop this." : "The reviewer has concerns."}</p>
                      {review.summary && <p className="mt-1 text-[var(--fg-muted)]">{review.summary}</p>}
                      {review.findings && review.findings.length > 0 && (
                        <ul className="mt-1 list-disc space-y-0.5 pl-4 text-[var(--fg-muted)]">
                          {review.findings.map((finding, i) => (
                            <li key={i}>{finding}</li>
                          ))}
                        </ul>
                      )}
                    </>
                  )}
                </div>
              )}

              <label className="block space-y-1">
                <span className="text-[11.5px] font-medium text-[var(--fg-muted)]">Title</span>
                <input
                  ref={titleRef}
                  data-diff-pr-title="true"
                  value={form.title}
                  onChange={(e) => onForm({ title: e.target.value })}
                  className={FIELD}
                />
              </label>
              <label className="block space-y-1">
                <span className="text-[11.5px] font-medium text-[var(--fg-muted)]">Description</span>
                <textarea
                  data-diff-pr-body="true"
                  rows={5}
                  value={form.body}
                  onChange={(e) => onForm({ body: e.target.value })}
                  placeholder="What changed, and how to test it"
                  className={`${FIELD} resize-y`}
                />
              </label>
              <div className="flex items-end gap-4">
                <label className="min-w-0 flex-1 space-y-1">
                  <span className="text-[11.5px] font-medium text-[var(--fg-muted)]">Merge into</span>
                  <input
                    data-diff-pr-base="true"
                    value={form.base}
                    onChange={(e) => onForm({ base: e.target.value })}
                    placeholder="Branch name"
                    spellCheck={false}
                    autoCapitalize="off"
                    className={`${FIELD} font-mono text-[12px]`}
                  />
                </label>
                <label className="flex h-8 cursor-pointer items-center gap-2">
                  <input
                    type="checkbox"
                    data-diff-pr-draft-toggle="true"
                    checked={form.draft}
                    onChange={(e) => onForm({ draft: e.target.checked })}
                    className="h-4 w-4 accent-[var(--accent)]"
                  />
                  Open as a draft
                </label>
              </div>

              {uncommitted > 0 && !committed && (
                <label className="flex cursor-pointer items-center gap-2">
                  <input
                    type="checkbox"
                    checked={commitFirst}
                    onChange={(e) => setCommitFirst(e.target.checked)}
                    className="h-4 w-4 shrink-0 accent-[var(--accent)]"
                  />
                  <span>
                    Commit the {uncommitted === 1 ? "changed file" : `${uncommitted.toLocaleString()} changed files`} first
                    {!commitFirst && <span className="text-[var(--warning)]">, or the pull request leaves {uncommitted === 1 ? "it" : "them"} out</span>}
                  </span>
                </label>
              )}

              {reviews !== null && (
                <div className="space-y-1">
                  <label className="flex cursor-pointer items-center gap-2 touch:min-h-11">
                    <input
                      type="checkbox"
                      data-pr-auto-review-toggle="true"
                      checked={reviews.auto_review_before_pr}
                      disabled={savingReviews || busy !== null}
                      onChange={(e) => saveReviews({ auto_review_before_pr: e.target.checked })}
                      className="h-4 w-4 shrink-0 accent-[var(--accent)]"
                    />
                    <span>Review the changes first</span>
                  </label>
                  {reviews.auto_review_before_pr && (
                    <div className="space-y-1.5 pl-6">
                      <p data-pr-auto-review-hint="true" className="text-[11.5px] text-[var(--fg-muted)]">
                        A model looks for bugs before each pull request of this project opens. This can take two minutes. Only models that
                        answer without tools can do it.
                      </p>
                      <ReviewerSelect settings={reviews} disabled={savingReviews || busy !== null} onChoose={(reviewer) => saveReviews({ reviewer })} />
                    </div>
                  )}
                </div>
              )}

              {error && (
                <div role="alert" className="rounded-lg border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-3 py-2">
                  <p className="whitespace-pre-wrap break-words">{error}</p>
                  {result?.url && (
                    <a
                      href={result.url}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="mt-1.5 inline-flex items-center gap-1 font-medium text-[var(--accent)] underline underline-offset-2"
                    >
                      Finish on {siteOf(result.url)}
                      <ExternalLink className="h-3 w-3" />
                    </a>
                  )}
                </div>
              )}
            </div>

            <footer className="flex justify-end gap-2 border-t border-[var(--border)] px-4 py-3">
              <button type="button" onClick={onClose} className="h-8 rounded-lg px-3 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]">
                Cancel
              </button>
              <button
                type="submit"
                data-diff-pr-create="true"
                disabled={!form.title.trim() || !form.base.trim() || busy !== null}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] disabled:opacity-40"
              >
                {busy === "create" && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                {busy === "create" ? "Opening…" : "Push and open"}
              </button>
            </footer>
          </form>
        )}
      </div>
    </div>,
    document.body,
  );
}
