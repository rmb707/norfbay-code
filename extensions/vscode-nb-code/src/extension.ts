import * as vscode from "vscode";
import { Client, Refused, type Project, type Thread } from "./client";
import { fenced, projectAround } from "./text";

const REFRESH_MS = 5000;

const client = () => new Client(vscode.workspace.getConfiguration("nbCode").get("address", "http://127.0.0.1:7337"));

async function currentProject(nb: Client): Promise<Project | undefined> {
  const file = vscode.window.activeTextEditor?.document.uri;
  const folder = (file && vscode.workspace.getWorkspaceFolder(file)) ?? vscode.workspace.workspaceFolders?.[0];
  return folder && projectAround(await nb.projects(), folder.uri.fsPath);
}

async function neededProject(nb: Client): Promise<Project> {
  const project = await currentProject(nb);
  if (!project) throw new Error("This folder isn't a project in NB Code yet. Add it there first.");
  return project;
}

const threadItem = (thread: Thread) => ({ label: thread.title, description: thread.is_running ? "Working" : "", thread });

async function send(what: string, title: string): Promise<void> {
  const nb = client();
  const project = await neededProject(nb);
  const fresh = { label: "$(add) New thread", description: project.title, thread: undefined };
  const chosen = await vscode.window.showQuickPick([fresh, ...(await nb.threads(project)).map(threadItem)], { placeHolder: "Send to" });
  if (!chosen) return;
  const words = await vscode.window.showInputBox({ prompt: "What should the agent do with it?", placeHolder: "Can stay empty" });
  if (words === undefined) return;
  const thread = chosen.thread ?? (await nb.newThread(project, title));
  await nb.send(thread, words.trim() ? `${words.trim()}\n\n${what}` : what);
  const answer = await vscode.window.showInformationMessage(`Sent to “${thread.title}”.`, "Open");
  if (answer) await open(nb, project, thread);
}

async function open(nb: Client, project: Project, thread: Thread): Promise<void> {
  await vscode.env.openExternal(vscode.Uri.parse(await nb.page(project, thread)));
}

function neededEditor(): vscode.TextEditor {
  const editor = vscode.window.activeTextEditor;
  if (!editor) throw new Error("Open a file first.");
  return editor;
}

async function sendSelection(): Promise<void> {
  const { document, selection } = neededEditor();
  const path = vscode.workspace.asRelativePath(document.uri, false);
  const code = selection.isEmpty ? document.lineAt(selection.active.line).text : document.getText(selection);
  const [first, last] = [selection.start.line + 1, selection.end.line + 1];
  const place = `${path}:${first}${last > first ? `-${last}` : ""}`;
  await send(`\`${place}\`\n${fenced(code, document.languageId)}`, place);
}

async function sendProblem(): Promise<void> {
  const { document, selection } = neededEditor();
  const problems = vscode.languages.getDiagnostics(document.uri);
  const line = selection.active.line;
  const problem = problems.find(({ range }) => range.contains(selection.active)) ?? problems.find(({ range }) => range.start.line <= line && line <= range.end.line);
  if (!problem) throw new Error("There is no problem at the cursor.");
  const { start } = problem.range;
  const place = `${vscode.workspace.asRelativePath(document.uri, false)}:${start.line + 1}:${start.character + 1}`;
  const kind = vscode.DiagnosticSeverity[problem.severity];
  const from = problem.source ? ` from ${problem.source}` : "";
  const code = fenced(document.lineAt(start.line).text, document.languageId);
  await send(`${kind}${from} at \`${place}\`:\n${fenced(problem.message, "text")}\n${code}`, `${kind} at ${place}`);
}

async function showThreads(): Promise<void> {
  const nb = client();
  const project = await neededProject(nb);
  const chosen = await vscode.window.showQuickPick((await nb.threads(project)).map(threadItem), { placeHolder: `Threads of ${project.title}` });
  if (chosen) await open(nb, project, chosen.thread);
}

export function activate(context: vscode.ExtensionContext): void {
  const command = (name: string, does: () => Promise<void>) =>
    vscode.commands.registerCommand(name, () => does().catch((error: Error) => void vscode.window.showErrorMessage(error.message)));
  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 0);
  status.name = "NB Code";
  status.command = "nbCode.showThreads";

  let timer: NodeJS.Timeout | undefined;
  let ended = false;
  const refresh = async () => {
    try {
      const nb = client();
      const project = await currentProject(nb);
      const working = project ? (await nb.threads(project)).filter((thread) => thread.is_running).length : 0;
      status.text = working ? `$(sync~spin) NB Code: ${working} working` : "NB Code";
      status.tooltip = project ? `Threads of ${project.title}` : "This folder isn't a project in NB Code yet.";
      status.show();
    } catch (error) {
      if (error instanceof Refused) {
        status.text = "$(warning) NB Code";
        status.tooltip = error.message;
        status.show();
      } else {
        // Nothing to click on while NB Code isn't running.
        status.hide();
      }
    }
    // Only after the last answer, so that a slow one doesn't pile up others.
    if (!ended) timer = setTimeout(() => void refresh(), REFRESH_MS);
  };
  void refresh();

  context.subscriptions.push(
    status,
    command("nbCode.sendSelection", sendSelection),
    command("nbCode.sendProblem", sendProblem),
    command("nbCode.showThreads", showThreads),
    { dispose: () => { ended = true; clearTimeout(timer); } },
  );
}
