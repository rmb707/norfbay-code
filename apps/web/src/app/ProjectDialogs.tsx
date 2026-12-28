import { Suspense } from "react";
import { ErrorBoundary } from "../components/ErrorBoundary";
import { projectName } from "../modelLabels";
import { JiraDialog, PastConversations, PullRequestList } from "./panels";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useNavigation } from "./useNavigation";
import type { useSideViews } from "./useSideViews";

/** Jira, earlier agent conversations and the list of pull requests. */
export function ProjectDialogs({
  openSettingsTab, setPullListOf, pullListOf, setJiraOf, jiraOf, setPastOf, pastOf, selectedProjectId, tree, openProject,
  openThread, showPullRequest,
}: Pick<
    ReturnType<typeof useDialogs>,
    "openSettingsTab" | "setPullListOf" | "pullListOf" | "setJiraOf" | "jiraOf" | "setPastOf" | "pastOf"
  > &
  Pick<ReturnType<typeof useSelection>, "selectedProjectId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "tree"> &
  Pick<ReturnType<typeof useNavigation>, "openProject" | "openThread"> &
  Pick<ReturnType<typeof useSideViews>, "showPullRequest">) {
  return (
    <>
      {jiraOf && (
        <ErrorBoundary scope="modal" label="Jira" resetKey={jiraOf} onDismiss={() => setJiraOf(null)}>
          <Suspense fallback={null}>
            <JiraDialog
              projectId={jiraOf}
              projectTitle={projectName(tree.find((node) => node.project.id === jiraOf)?.project.title ?? "this project")}
              onOpenThread={(thread) => {
                setJiraOf(null);
                openThread(thread);
              }}
              onConnect={() => {
                setJiraOf(null);
                openSettingsTab("integrations", undefined, "Jira");
              }}
              onClose={() => setJiraOf(null)}
            />
          </Suspense>
        </ErrorBoundary>
      )}

      {pastOf && (
        <ErrorBoundary scope="modal" label="Earlier agent conversations" resetKey={pastOf} onDismiss={() => setPastOf(null)}>
          <Suspense fallback={null}>
            <PastConversations
              projectId={pastOf}
              projectTitle={projectName(tree.find((node) => node.project.id === pastOf)?.project.title ?? "this project")}
              onOpenThread={(thread) => {
                setPastOf(null);
                openThread(thread);
              }}
              onClose={() => setPastOf(null)}
            />
          </Suspense>
        </ErrorBoundary>
      )}

      {pullListOf && (
        <ErrorBoundary scope="modal" label="The list of pull requests" resetKey={pullListOf.projectId} onDismiss={() => setPullListOf(null)}>
        <Suspense fallback={null}>
          <PullRequestList
            projectId={pullListOf.projectId}
            tab={pullListOf.tab}
            projectTitle={projectName(tree.find((node) => node.project.id === pullListOf.projectId)?.project.title ?? "this project")}
            onShow={(url) => {
              setPullListOf(null);
              // It is picked for the thread that is open, so its project has to open first.
              if (pullListOf.projectId !== selectedProjectId) openProject(pullListOf.projectId);
              showPullRequest(url);
            }}
            onOpenThread={(thread, url) => {
              setPullListOf(null);
              openThread(thread);
              if (!url.includes("/issues/")) showPullRequest(null);
            }}
            onConnect={() => {
              const focus = pullListOf.tab === "linear" ? "Linear" : "GitLab";
              setPullListOf(null);
              openSettingsTab("integrations", undefined, focus);
            }}
            onClose={() => setPullListOf(null)}
          />
        </Suspense>
        </ErrorBoundary>
      )}
    </>
  );
}
