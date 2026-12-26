/**
 * Decides what the page shows. On a computer's own address, and in the desktop app, that is simply
 * the app. The public website shows the same app when it is paired with a computer, and otherwise
 * a way to reach the owner's computers. People who have a key for the router can also chat there.
 */
import { ArrowUp, Loader2, Mic, Square, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { errorText } from "../api";
import { MarkdownView } from "../components/MarkdownView";
import { Modal } from "../components/Modal";
import { NorfBayMonogram } from "../components/NBCodeLogo";
import { ActionButton, ActionLink, Loading, NBRouterWalletModal, Notice, formatUsd, useAction } from "../components/NBRouterWalletModal";
import { TailscaleConnectModal } from "../components/TailscaleConnectModal";
import {
  WALLET_CHANGED,
  consumeApprovalHash,
  consumePairingHash,
  getActiveMachine,
  hasPairingHash,
  installDaemonTransport,
  isHostedWebOrigin,
  requestPairing,
  showMachine,
  type PairingLink,
} from "../daemonTransport";
import { useKeyboardInset } from "../hooks/useKeyboardInset";
import {
  beginSignIn,
  getLinkSession,
  linkOffered,
  type LinkAuthSession,
  type PendingAuthCallback,
} from "../link/auth";
import { authCallbackAtStart } from "../link/callback";
import { LinkGate } from "../link/LinkGate";
import { ApproveWebsite } from "./ApproveWebsite";
import { ComputerFiles, prepareComputerFiles } from "./ComputerFiles";
import type { HostedMode, NBRouterModel, NBRouterStatus, NBRouterStreamEvent, SavedMachine } from "./contracts";
import { proofInWords } from "./machineProof";
import {
  createBrowserWalletBridge,
  fetchRouterModels,
  savedAccountKey,
  savedRouterUrl,
  showsRouter,
  streamEncryptedChat,
  transcribeWithRouter,
} from "./nbrouterClient";
import { createSharedWalletBridge } from "./sharedWallet";
import { connectPairedMachine } from "./tailscaleAuth";
import { toWav } from "./wav";

const PAIRING_ENDED = "nb-pairing-ended";
const sharedWallet = createSharedWalletBridge();
const MODEL_KEY = "nb-router:model";
/** Long replies are drawn at most this often while they arrive. */
const DRAW_EVERY_MS = 50;
const SHORTEST_RECORDING_MS = 400;

interface Start {
  mode: HostedMode;
  machine: SavedMachine | null;
  link: PairingLink | null;
  brokenLink: boolean;
  linkSession: LinkAuthSession | null;
  authCallback: PendingAuthCallback | null;
  /** On a computer's own page: the website's request to use it. */
  approval: string | null;
}

let started: Start | null = null;

/** Runs once per page load, before the app makes its first request. */
function start(): Start {
  if (started) return started;
  const nothing = {
    machine: null,
    link: null,
    brokenLink: false,
    linkSession: null,
    authCallback: null,
    approval: null,
  };
  if (!isHostedWebOrigin()) return (started = { ...nothing, mode: "desktop", approval: consumeApprovalHash() });
  const authCallback = authCallbackAtStart;
  const hadLink = hasPairingHash();
  const link = consumePairingHash();
  const linkSession = !hadLink ? getLinkSession() : null;
  // Going back in the browser can bring up an old answer, which is no reason to end a sign-in that works.
  if (authCallback && (authCallback.expected || !linkSession)) {
    void prepareComputerFiles();
    return (started = { ...nothing, mode: "norfbay_linked", authCallback });
  }
  if (linkSession) {
    void prepareComputerFiles();
    return (started = { ...nothing, mode: "norfbay_linked", linkSession });
  }
  const machine = getActiveMachine();
  if (machine && !hadLink) {
    installDaemonTransport(machine, () => window.dispatchEvent(new Event(PAIRING_ENDED)));
    void prepareComputerFiles();
    return (started = { ...nothing, mode: "tailscale_paired", machine });
  }
  return (started = { ...nothing, mode: "cloud_standalone", link, brokenLink: hadLink && !link });
}

export function HostedWebGate({ children }: { children: ReactNode }) {
  const [boot] = useState(start);
  const [signedOut, setSignedOut] = useState(false);
  const [authNotice, setAuthNotice] = useState<string | null>(null);
  const { mode, machine, link, brokenLink, linkSession, authCallback, approval } = boot;
  useEffect(() => {
    if (mode === "desktop") return;
    // A pairing link opened in this same tab only changes the hash. Starting over reads and clears it.
    const onHashChange = () => hasPairingHash() && window.location.reload();
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, [mode]);
  if (approval) return <ApproveWebsite state={approval} />;
  if (mode === "desktop") return children;
  if (mode === "norfbay_linked" && !signedOut) {
    return (
      <LinkGate
        initialSession={linkSession}
        authCallback={authCallback}
        onSignedOut={(notice) => {
          setAuthNotice(notice ?? null);
          setSignedOut(true);
        }}
        renderWalletControls={(hostName) => <LinkedWalletControls label={hostName} />}
      >
        <ComputerFiles>{children}</ComputerFiles>
      </LinkGate>
    );
  }
  if (machine) return <PairedShell machine={machine}><ComputerFiles>{children}</ComputerFiles></PairedShell>;
  const Page = showsRouter(!!savedAccountKey(savedRouterUrl())) ? PrivateChat : StartPage;
  return <Page link={link} brokenLink={brokenLink} authNotice={authNotice} />;
}

function PairedShell({ machine, children }: { machine: SavedMachine; children: ReactNode }) {
  const [shown, setShown] = useState(true);
  const [ended, setEnded] = useState(false);
  const [open, setOpen] = useState<"connect" | "wallet" | "share" | null>(null);
  const closeWallet = () => {
    setOpen(null);
    window.dispatchEvent(new Event(WALLET_CHANGED));
  };
  useEffect(() => {
    const onEnded = () => {
      setEnded(true);
      setShown(true);
    };
    window.addEventListener(PAIRING_ENDED, onEnded);
    return () => window.removeEventListener(PAIRING_ENDED, onEnded);
  }, []);
  return (
    <div className="flex h-full flex-col bg-[var(--bg)]">
      {shown && (
        <div
          data-machine-bar={ended ? "ended" : "connected"}
          role={ended ? "alert" : "status"}
          className="flex min-h-11 shrink-0 items-center gap-1 border-b border-[var(--border)] bg-[var(--sidebar)] pl-4 text-[12px] text-[var(--fg-muted)]"
        >
          <span aria-hidden="true" className={`mr-1.5 h-1.5 w-1.5 shrink-0 rounded-full ${ended ? "bg-[var(--warning)]" : "bg-[var(--success)]"}`} />
          <span className={`min-w-0 flex-1 ${ended ? "py-2" : "truncate"}`}>
            {ended ? (
              `${machine.label} ended this pairing.`
            ) : (
              <>
                <span className="max-sm:hidden">Connected to </span>
                {machine.label}
              </>
            )}
          </span>
          {ended ? (
            <BarButton onClick={() => requestPairing(machine.url)}>Reconnect</BarButton>
          ) : (
            <WalletButton onOpen={setOpen} />
          )}
          <BarButton onClick={() => setOpen("connect")}>Switch</BarButton>
          <BarButton onClick={() => showMachine(null)}>Leave</BarButton>
          <BarButton label="Hide this bar" onClick={() => setShown(false)}>
            <X className="h-3.5 w-3.5" />
          </BarButton>
        </div>
      )}
      <div className="min-h-0 flex-1">{children}</div>
      {open === "connect" && <TailscaleConnectModal onClose={() => setOpen(null)} />}
      <NBRouterWalletModal
        open={open === "wallet"}
        bridge={sharedWallet}
        onClose={closeWallet}
      />
      {open === "share" && <ShareWallet label={new URL(machine.url).host} onClose={closeWallet} />}
    </div>
  );
}

/** Wallet button + modals reused in the NorfBay link connected bar. */
function LinkedWalletControls({ label }: { label: string }) {
  const [open, setOpen] = useState<"wallet" | "share" | null>(null);
  const closeWallet = () => {
    setOpen(null);
    window.dispatchEvent(new Event(WALLET_CHANGED));
  };
  return (
    <>
      <WalletButton onOpen={setOpen} />
      <NBRouterWalletModal open={open === "wallet"} bridge={sharedWallet} onClose={closeWallet} />
      {open === "share" && <ShareWallet label={label} onClose={closeWallet} />}
    </>
  );
}

/** The computer's balance. When it has no wallet yet, it can use this browser's. */
function WalletButton({ onOpen }: { onOpen: (dialog: "wallet" | "share") => void }) {
  const [status, setStatus] = useState<NBRouterStatus | null>(null);
  useEffect(() => {
    const load = () => void sharedWallet.getStatus().then(setStatus, () => setStatus(null)); // The wallet explains what is wrong when it is opened.
    load();
    window.addEventListener(WALLET_CHANGED, load);
    window.addEventListener("focus", load);
    return () => {
      window.removeEventListener(WALLET_CHANGED, load);
      window.removeEventListener("focus", load);
    };
  }, []);
  if (status && !status.configured && savedAccountKey(status.routerUrl)) {
    return <BarButton name="share-wallet" onClick={() => onOpen("share")}>Use my wallet here</BarButton>;
  }
  if (!showsRouter(!!status?.configured)) return null;
  return <BarButton name="wallet" onClick={() => onOpen("wallet")}>{status?.balance ? `Wallet ${formatUsd(status.balance.balanceUsd)}` : "Wallet"}</BarButton>;
}

/** Whoever runs the computer can spend a wallet given to it, so its full address or name is shown first. */
function ShareWallet({ label, onClose }: { label: string; onClose: () => void }) {
  const { busy, run, notice } = useAction();
  const share = () =>
    run("share", async () => {
      const accountKey = savedAccountKey((await sharedWallet.getStatus()).routerUrl);
      if (!accountKey) throw new Error("This browser has no wallet to use there.");
      await sharedWallet.importAccountKey(accountKey);
      onClose();
    });
  return (
    <Modal title="Use your wallet on this computer?" onClose={onClose}>
      <div data-share-wallet="true" className="space-y-4">
        <p className="rounded-lg bg-[var(--bg)] px-3 py-2.5 font-mono text-[12px] break-all text-[var(--fg)]">{label}</p>
        <p className="text-[12.5px] leading-relaxed text-[var(--fg-muted)]">Your private key is saved there, and work on that computer can spend your balance. Continue only if it is yours.</p>
        {notice}
        <div className="flex flex-wrap justify-end gap-2">
          <ActionButton onClick={onClose}>Cancel</ActionButton>
          <ActionButton data-share-confirm="true" tone="primary" busy={!!busy} onClick={() => void share()}>Use my wallet</ActionButton>
        </div>
      </div>
    </Modal>
  );
}

function BarButton({ label, name, onClick, children }: { label?: string; name?: string; onClick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      data-bar={name}
      aria-label={label}
      onClick={onClick}
      className="flex min-h-11 min-w-11 shrink-0 items-center justify-center px-2.5 font-medium text-[var(--fg-muted)] transition hover:text-[var(--fg)]"
    >
      {children}
    </button>
  );
}

/** Anyone can send a link, so the computer it names is shown first, unless this browser just asked that computer. */
function ConfirmPairing({ link, onCancel }: { link: PairingLink; onCancel: () => void }) {
  const { busy, run, notice } = useAction();
  const open = useRef(false);
  const connect = useCallback(
    () =>
      run("connect", async () => {
        const machine = await connectPairedMachine(link.url, link.pairToken);
        if (open.current) showMachine(machine.id);
      }),
    [run, link],
  );
  useEffect(() => {
    open.current = true;
    if (link.requested) void connect();
    return () => {
      open.current = false;
    };
  }, [link, connect]);
  if (link.requested && !notice) return <Modal title="Connecting" onClose={onCancel}><Loading>Opening {new URL(link.url).host}…</Loading></Modal>;
  return (
    <Modal title="Connect to this computer?" onClose={onCancel}>
      <div data-confirm-link="true" className="space-y-4">
        <p className="rounded-lg bg-[var(--bg)] px-3 py-2.5 font-mono text-[12px] break-all text-[var(--fg)]">{new URL(link.url).host}</p>
        <p className="text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
          Continue only if this is your computer and you made this link yourself. What you type here goes to that computer, and this website will be able to run commands on it.
        </p>
        {notice}
        <div className="flex flex-wrap justify-end gap-2">
          <ActionButton onClick={onCancel}>Cancel</ActionButton>
          <ActionButton tone="primary" busy={!!busy} onClick={() => void connect()}>Connect</ActionButton>
        </div>
      </div>
    </Modal>
  );
}

const INCOMPLETE_LINK = "That pairing link isn't complete. Copy the whole link from your computer.";

function PageHeader({ children }: { children?: ReactNode }) {
  return (
    <header className="flex min-h-14 shrink-0 flex-wrap items-center gap-2 border-b border-[var(--border)] px-3 py-1.5 sm:px-4">
      <NorfBayMonogram className="h-4 w-6 shrink-0" />
      <h1 className="min-w-0 flex-1 truncate text-[13.5px] font-semibold tracking-[-0.02em]">NB Code</h1>
      {children}
    </header>
  );
}

const SOURCE = "https://github.com/rmb707/norfbay-code";
const DOWNLOAD = `${SOURCE}/releases/latest/download/NB-Code-macos-arm64.dmg`;
/** An iPad says it is a Mac, too, but no Mac has a touch screen. */
const IS_MAC = /Mac/.test(navigator.platform) && navigator.maxTouchPoints === 0;

function StartPage({
  link,
  brokenLink,
  authNotice,
}: {
  link: PairingLink | null;
  brokenLink: boolean;
  authNotice: string | null;
}) {
  const [dialog, setDialog] = useState<"connect" | "pairing" | null>(link ? "pairing" : null);
  const { busy, run, notice } = useAction();
  const signIn = () => run("sign-in", () => beginSignIn());
  const signsIn = linkOffered();
  return (
    <div data-hosted-start="true" data-app-shell="true" className="flex h-full flex-col bg-[var(--bg)] text-[var(--fg)]">
      <PageHeader />
      <main className="min-h-0 flex-1 overflow-y-auto">
        <div className="flex min-h-full flex-col items-center justify-center gap-4 px-6 py-10 text-center">
          <h2 className="text-balance text-[26px] font-semibold leading-tight tracking-[-0.03em]">All your coding agents in one window</h2>
          <p className="max-w-lg text-pretty text-[13.5px] leading-relaxed text-[var(--fg-muted)]">
            NB Code runs Claude Code, Codex, Cursor and others side by side on your computer and shows what they changed.
            It uses the subscriptions you have, free models through Ollama or LM Studio, or one key from a router such as
            OpenRouter. It is free and open source, and needs no account.
          </p>
          <div className="flex flex-wrap items-center justify-center gap-2">
            {signsIn && (
              <ActionButton data-norfbay-sign-in="true" tone="primary" busy={busy === "sign-in"} onClick={() => void signIn()}>
                Sign in with NorfBay
              </ActionButton>
            )}
            {IS_MAC && (
              <ActionLink data-download-app="true" tone={signsIn ? "quiet" : "primary"} href={DOWNLOAD} download>
                Download for Mac
              </ActionLink>
            )}
            <ActionButton data-connect-computer="true" tone={signsIn || IS_MAC ? "quiet" : "primary"} onClick={() => setDialog("connect")}>
              {signsIn ? "Connect another way" : "Connect a computer"}
            </ActionButton>
            <ActionLink data-source-code="true" href={SOURCE}>
              Source code
            </ActionLink>
          </div>
          <p className="max-w-lg text-pretty text-[12px] leading-relaxed text-[var(--fg-muted)]">
            {signsIn && "Sign in with NorfBay to reach your computer from any browser without Tailscale. Encrypted between your devices. The relay can't read it. "}
            The Mac app needs an Apple chip and macOS 13 or newer. On Linux you build it from the source.
            {!signsIn && " When NB Code runs on a computer of yours, connect it here to work on its projects from any browser."}
          </p>
          {authNotice && <Notice tone="warning">{authNotice}</Notice>}
          {notice}
          {brokenLink && <Notice tone="warning">{INCOMPLETE_LINK}</Notice>}
          <img
            src="/app.jpg"
            width={1920}
            height={1271}
            alt="NB Code with three example projects. An agent answers with a chart of the time until checkout opens and a diagram of the new steps."
            className="mt-4 h-auto w-full max-w-4xl rounded-xl border border-[var(--border)] shadow-2xl"
          />
        </div>
      </main>
      {dialog === "connect" && <TailscaleConnectModal onClose={() => setDialog(null)} />}
      {dialog === "pairing" && link && <ConfirmPairing link={link} onCancel={() => leavePairing(() => setDialog(null))} />}
    </div>
  );
}

/** The link may have interrupted a computer that was already connected. Then go back to it. */
function leavePairing(close: () => void) {
  close();
  if (getActiveMachine()) window.location.reload();
}

interface ChatMessage {
  role: "user" | "assistant";
  content: string;
  reasoning?: string;
  receipt?: NBRouterStreamEvent;
  error?: string;
  /** The model whose machines have to prove themselves first. */
  checking?: string;
}

function PrivateChat({
  link,
  brokenLink,
  authNotice,
}: {
  link: PairingLink | null;
  brokenLink: boolean;
  authNotice: string | null;
}) {
  useKeyboardInset();
  const bridge = useMemo(() => createBrowserWalletBridge(), []);
  const [dialog, setDialog] = useState<"connect" | "wallet" | "pairing" | null>(link ? "pairing" : null);
  const [routerUrl, setRouterUrl] = useState(savedRouterUrl);
  const [accountKey, setAccountKey] = useState(() => savedAccountKey(savedRouterUrl()));
  const [balance, setBalance] = useState<number | null>(null);
  const { models, model, choose, error: modelsError, reload } = useModels(routerUrl);
  const [notice, setNotice] = useState(brokenLink ? INCOMPLETE_LINK : authNotice);
  const { messages, answering, ask, stop } = useChat();
  const { busy: signingIn, run: runSignIn, notice: signInNotice } = useAction();

  const refreshBalance = useCallback(async () => {
    if (!savedAccountKey(savedRouterUrl())) return setBalance(null);
    try {
      setBalance((await bridge.getStatus()).balance?.balanceUsd ?? null);
    } catch {
      setBalance(null); // The wallet explains what is wrong when it is opened.
    }
  }, [bridge]);
  useEffect(() => void refreshBalance(), [refreshBalance, accountKey]);

  const send = async (history: ChatMessage[]) => {
    if (!accountKey) return setDialog("wallet");
    if (!model) return;
    await ask(history, { routerUrl, accountKey, model: model.id });
    void refreshBalance();
  };

  return (
    <div data-hosted-chat="true" data-app-shell="true" className="flex h-full flex-col bg-[var(--bg)] text-[var(--fg)]">
      <PageHeader>
        <ActionButton data-open-wallet="true" onClick={() => setDialog("wallet")}>
          {balance === null ? "Private wallet" : `Wallet ${formatUsd(balance)}`}
        </ActionButton>
        {linkOffered() && (
          <ActionButton data-norfbay-sign-in="true" tone="primary" busy={signingIn === "sign-in"} onClick={() => void runSignIn("sign-in", () => beginSignIn())}>
            Sign in with NorfBay
          </ActionButton>
        )}
        <ActionButton data-connect-computer="true" tone={linkOffered() ? undefined : "primary"} onClick={() => setDialog("connect")}>
          {linkOffered() ? "Connect another way" : "Connect a computer"}
        </ActionButton>
      </PageHeader>

      <Transcript messages={messages} answering={answering} onRetry={() => void send(messages.slice(0, -1))}>
        <h2 className="text-[20px] font-semibold tracking-[-0.02em]">Your projects, or a private chat</h2>
        <p className="mt-2 max-w-md text-[13px] leading-relaxed text-[var(--fg-muted)]">
          Connect a computer to work on its projects from here, with the same wallet. Or ask something here: this browser encrypts each message for the protected machines that run the model, so our router can't read it. This page forgets the chat when you close it.
        </p>
      </Transcript>

      <div className="mx-auto w-full max-w-3xl shrink-0 space-y-2 px-3 pb-3 sm:px-4">
        {signInNotice}
        {notice && <Notice tone="warning">{notice}</Notice>}
        {modelsError && (
          <Notice tone="danger">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span>{modelsError}</span>
              <ActionButton onClick={reload}>Try again</ActionButton>
            </div>
          </Notice>
        )}
        <Composer
          answering={answering}
          ready={!accountKey || !!model}
          onSend={(content) => void send([...messages, { role: "user", content }])}
          onStop={stop}
          onNotice={setNotice}
          transcribe={accountKey ? async (audio) => transcribeWithRouter(await toWav(audio), { routerUrl, accountKey }) : null}
          onNeedsWallet={() => setDialog("wallet")}
        >
          <ModelSelect models={models} value={model} onChange={choose} />
        </Composer>
      </div>

      {dialog === "connect" && <TailscaleConnectModal onClose={() => setDialog(null)} />}
      <NBRouterWalletModal
        open={dialog === "wallet"}
        bridge={bridge}
        onBalanceChange={setBalance}
        onClose={() => {
          setDialog(null);
          setRouterUrl(savedRouterUrl());
          setAccountKey(savedAccountKey(savedRouterUrl()));
        }}
      />
      {dialog === "pairing" && link && <ConfirmPairing link={link} onCancel={() => leavePairing(() => setDialog(null))} />}
    </div>
  );
}

function useModels(routerUrl: string) {
  const [models, setModels] = useState<NBRouterModel[]>([]);
  const [chosen, setChosen] = useState(() => window.localStorage.getItem(MODEL_KEY));
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let current = true;
    setError(null);
    fetchRouterModels(routerUrl).then(
      (all) => {
        if (!current) return;
        const available = all.filter((model) => model.available);
        setModels(available);
        if (!available.length) setError("This router has no chat models ready right now.");
      },
      (failure: unknown) => current && setError(errorText(failure)),
    );
    return () => {
      current = false;
    };
  }, [routerUrl, attempt]);
  return {
    models,
    model: models.find((model) => model.id === chosen) ?? models.at(0) ?? null,
    choose: (id: string) => {
      window.localStorage.setItem(MODEL_KEY, id);
      setChosen(id);
    },
    error,
    reload: () => setAttempt((count) => count + 1),
  };
}

type ChatTarget = Pick<Parameters<typeof streamEncryptedChat>[0], "routerUrl" | "accountKey" | "model">;

/** One conversation, kept in memory only. */
function useChat() {
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [answering, setAnswering] = useState(false);
  const running = useRef<AbortController | null>(null);
  useEffect(() => () => running.current?.abort(), []);

  const ask = async (history: ChatMessage[], target: ChatTarget) => {
    const controller = new AbortController();
    running.current = controller;
    let reply: ChatMessage = { role: "assistant", content: "" };
    let drawnAt = 0;
    const draw = () => {
      drawnAt = performance.now();
      setMessages([...history, reply]);
    };
    draw();
    setAnswering(true);
    const conversation = history.filter((message) => message.content).map(({ role, content }) => ({ role, content }));
    for await (const event of streamEncryptedChat({ ...target, messages: conversation, signal: controller.signal })) {
      if (event.type === "delta") reply = { ...reply, content: reply.content + event.text };
      else if (event.type === "reasoning") reply = { ...reply, reasoning: (reply.reasoning ?? "") + event.text };
      else if (event.type === "error") reply = { ...reply, error: event.error };
      else if (event.type === "checking") reply = { ...reply, checking: event.model };
      else reply = { ...reply, receipt: event, checking: undefined };
      if (performance.now() - drawnAt >= DRAW_EVERY_MS) draw();
    }
    draw();
    setAnswering(false);
  };
  return { messages, answering, ask, stop: () => running.current?.abort() };
}

function Transcript({ messages, answering, onRetry, children }: { messages: ChatMessage[]; answering: boolean; onRetry: () => void; children: ReactNode }) {
  const scroller = useRef<HTMLDivElement>(null);
  const following = useRef(true);
  useEffect(() => {
    const box = scroller.current;
    if (box && following.current) box.scrollTop = box.scrollHeight;
  }, [messages]);
  return (
    <div
      ref={scroller}
      className="min-h-0 flex-1 overflow-y-auto"
      onScroll={({ currentTarget: box }) => {
        following.current = box.scrollHeight - box.scrollTop - box.clientHeight < 80;
      }}
    >
      {messages.length === 0 ? (
        <div className="flex min-h-full flex-col items-center justify-center px-6 py-10 text-center">{children}</div>
      ) : (
        <div role="log" aria-busy={answering} className="mx-auto w-full max-w-3xl space-y-6 px-4 py-6">
          {messages.map((message, index) =>
            message.role === "user" ? (
              <div key={index} className="ml-auto w-fit max-w-[85%] rounded-2xl bg-[var(--message-surface)] px-4 py-2.5 text-[14px] leading-relaxed break-words whitespace-pre-wrap">
                {message.content}
              </div>
            ) : (
              <Reply key={index} message={message} live={answering && index === messages.length - 1} onRetry={!answering && index === messages.length - 1 ? onRetry : null} />
            ),
          )}
        </div>
      )}
    </div>
  );
}

function Reply({ message, live, onRetry }: { message: ChatMessage; live: boolean; onRetry: (() => void) | null }) {
  const { content, reasoning, receipt, error, checking } = message;
  return (
    <div data-reply={live ? "live" : "done"} className="space-y-3 text-[14px]">
      {reasoning && (
        <details className="text-[12.5px] text-[var(--fg-muted)]">
          <summary className="flex min-h-11 w-fit cursor-pointer items-center font-medium">{live && !content ? "Thinking…" : "Show thinking"}</summary>
          <p className="border-l-2 border-[var(--border-strong)] pl-3 leading-relaxed break-words whitespace-pre-wrap">{reasoning}</p>
        </details>
      )}
      {content && <MarkdownView content={content} />}
      {live && !content && !reasoning && (
        <p role="status" className="flex items-center gap-2 text-[12.5px] text-[var(--fg-subtle)]">
          <Loader2 className="h-3.5 w-3.5 animate-spin" />
          {checking ? `Checking the machines of ${checking}…` : "Waiting for a reply…"}
        </p>
      )}
      {error && (
        <Notice tone="danger">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span>{error}</span>
            {onRetry && <ActionButton onClick={onRetry}>Try again</ActionButton>}
          </div>
        </Notice>
      )}
      {!live && receipt && (
        <details data-receipt="true" className="text-[11px] text-[var(--fg-subtle)]">
          <summary className="flex min-h-11 w-fit cursor-pointer items-center">
            {receipt.model}
            {" · Encrypted on this device for machines that proved what they are"}
          </summary>
          {receipt.proof && <p className="max-w-prose leading-relaxed">{proofInWords(receipt.proof)}</p>}
        </details>
      )}
    </div>
  );
}

function ModelSelect({ models, value, onChange }: { models: NBRouterModel[]; value: NBRouterModel | null; onChange: (id: string) => void }) {
  return (
    <select
      aria-label="Model"
      value={value?.id ?? ""}
      disabled={!models.length}
      onChange={(event) => onChange(event.target.value)}
      className="min-h-11 max-w-52 min-w-0 truncate rounded-lg bg-transparent px-2 text-[12px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)]"
    >
      {!value && <option value="">No model yet</option>}
      {models.map((model) => (
        <option key={model.id} value={model.id}>
          {model.name}
          {model.privacyTier === "tee" ? " · secure hardware" : ""}
        </option>
      ))}
    </select>
  );
}

function Composer({
  answering,
  ready,
  onSend,
  onStop,
  onNotice,
  transcribe,
  onNeedsWallet,
  children,
}: {
  answering: boolean;
  ready: boolean;
  onSend: (text: string) => void;
  onStop: () => void;
  onNotice: (text: string | null) => void;
  /** Null until there is a wallet to pay with. */
  transcribe: ((audio: Blob) => Promise<string>) | null;
  onNeedsWallet: () => void;
  children: ReactNode;
}) {
  const [draft, setDraft] = useState("");
  const input = useRef<HTMLTextAreaElement>(null);
  const [knowsVoice, setKnowsVoice] = useState(false);
  const voice = useDictation(transcribe, onNotice, (text) => {
    setDraft((current) => (current.trim() ? `${current.trim()} ${text}` : text));
    input.current?.focus();
  });
  const canSend = ready && !answering && !!draft.trim();
  const send = () => {
    if (!canSend) return;
    onNotice(null);
    onSend(draft.trim());
    // Without a wallet nothing is sent yet, so the words stay.
    if (transcribe) setDraft("");
  };
  const speak = () => {
    if (!transcribe) return onNeedsWallet();
    if (knowsVoice) return void voice.toggle();
    setKnowsVoice(true);
    onNotice("Speaking is less private than typing: our router and the service that turns speech into text can hear the recording. Press the microphone again to speak anyway.");
  };
  const round = "flex h-11 w-11 shrink-0 items-center justify-center rounded-full transition disabled:opacity-40";
  return (
    <form
      className="nb-composer-shell rounded-[22px] bg-[var(--surface)] p-2"
      onSubmit={(event) => {
        event.preventDefault();
        send();
      }}
    >
      <textarea
        ref={input}
        data-hosted-input="true"
        aria-label="Message"
        rows={2}
        value={draft}
        placeholder="Ask anything"
        onChange={(event) => setDraft(event.target.value)}
        onKeyDown={(event) => {
          if (event.key !== "Enter" || event.shiftKey || event.nativeEvent.isComposing) return;
          event.preventDefault();
          send();
        }}
        className="nb-composer-input field-sizing-content max-h-52 min-h-14 w-full resize-none bg-transparent px-2.5 py-2 text-[14px] leading-relaxed text-[var(--fg)] placeholder:text-[var(--fg-subtle)] touch:text-base"
      />
      <div className="flex items-center gap-1">
        {children}
        <span className="flex-1" />
        <button
          type="button"
          data-voice={voice.state}
          aria-label={voice.state === "recording" ? "Stop recording" : "Speak with NorfBay Voice"}
          aria-pressed={voice.state === "recording"}
          disabled={voice.state === "transcribing"}
          onClick={speak}
          className={`${round} ${voice.state === "recording" ? "bg-[var(--danger)] text-[var(--danger-fg)]" : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)]"}`}
        >
          {voice.state === "transcribing" ? <Loader2 className="h-4 w-4 animate-spin" /> : voice.state === "recording" ? <Square className="h-3.5 w-3.5" /> : <Mic className="h-4 w-4" />}
        </button>
        {answering ? (
          <button type="button" aria-label="Stop" onClick={onStop} className={`${round} bg-[var(--accent)] text-[var(--accent-fg)]`}>
            <Square className="h-3.5 w-3.5" />
          </button>
        ) : (
          <button type="submit" aria-label="Send" disabled={!canSend} className={`${round} bg-[var(--accent)] text-[var(--accent-fg)]`}>
            <ArrowUp className="h-4 w-4" />
          </button>
        )}
      </div>
    </form>
  );
}

/** Records speech and hands back its text. Leaving the page turns the microphone off. */
function useDictation(
  transcribe: ((audio: Blob) => Promise<string>) | null,
  onNotice: (text: string | null) => void,
  onText: (text: string) => void,
) {
  const [state, setState] = useState<"idle" | "recording" | "transcribing">("idle");
  const recorder = useRef<MediaRecorder | null>(null);
  const release = () => {
    if (!recorder.current) return;
    recorder.current.onstop = null;
    recorder.current.stream.getTracks().forEach((track) => track.stop());
    recorder.current = null;
  };
  useEffect(() => release, []);

  const finish = async (audio: Blob, durationMs: number) => {
    release();
    if (!transcribe || durationMs < SHORTEST_RECORDING_MS) return setState("idle");
    setState("transcribing");
    try {
      const text = await transcribe(audio);
      if (text) onText(text);
      else onNotice("No speech was heard. Try again.");
    } catch (error) {
      onNotice(errorText(error));
    } finally {
      setState("idle");
    }
  };

  const toggle = async () => {
    if (recorder.current) return recorder.current.stop();
    onNotice(null);
    let stream: MediaStream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: true });
    } catch {
      return onNotice("Allow the microphone for this site to use voice.");
    }
    const type = ["audio/webm;codecs=opus", "audio/mp4"].find((candidate) => MediaRecorder.isTypeSupported(candidate));
    const recording = new MediaRecorder(stream, { mimeType: type });
    const startedAt = performance.now();
    const pieces: Blob[] = [];
    recording.ondataavailable = ({ data }) => pieces.push(data);
    recording.onstop = () => void finish(new Blob(pieces, { type: recording.mimeType }), performance.now() - startedAt);
    recorder.current = recording;
    recording.start();
    setState("recording");
  };
  return { state, toggle };
}
