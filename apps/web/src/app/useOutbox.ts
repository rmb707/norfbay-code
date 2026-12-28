import { useEffect } from "react";
import { api } from "../api";
import { dropUnsent, startOutbox, type Once, type Unsent } from "../outbox";
import { toDraft } from "../composer/message";
import { editInBox } from "../composer/useDraft";
import { isHostedWebOrigin } from "../daemonTransport";
import { useStableHandlers } from "../hooks/useStableHandlers";
import type { useNotify } from "./useNotify";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useRefresh } from "./useRefresh";
import type { useEventStream } from "./useEventStream";
import type { useSend } from "./useSend";

/** Messages that have not reached the daemon yet. */
export function useOutbox({ notify, sys, refreshNow, outboxRef, giveBack }: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useWorkspaceData>, "sys"> &
  Pick<ReturnType<typeof useRefresh>, "refreshNow"> &
  Pick<ReturnType<typeof useEventStream>, "outboxRef"> &
  Pick<ReturnType<typeof useSend>, "giveBack">) {
  const onOutbox = useStableHandlers({
    send: async ({ threadId, projectId, how, content, route }: Unsent, once: Once) => {
      if (how === "queue") await api.enqueueThought(projectId, threadId, content, once);
      else if (how === "steer") await api.steerThread(threadId, { content, ...route }, once);
      else await api.sendThreadMessage(threadId, { content, ...route }, once);
      void refreshNow();
    },
    refused: (message: Unsent, err: unknown) => giveBack(message, err, "Could not send"),
    // The app and the NB Code it came from are of the same version. The website's can be newer.
    takesOnce: () => !isHostedWebOrigin() || Boolean(sys?.takes_messages_once),
  });
  useEffect(() => {
    const outbox = startOutbox(onOutbox.send, onOutbox.refused, onOutbox.takesOnce);
    outboxRef.current = outbox;
    return outbox.stop;
  }, []);
  const takesOnce = sys?.takes_messages_once;
  useEffect(() => {
    if (takesOnce) outboxRef.current?.now();
  }, [takesOnce]);
  const takeOutUnsent = ({ id, tried }: Unsent): boolean => {
    const isOut = dropUnsent(id);
    if (!isOut) notify("It was sent already");
    else if (tried) notify("It may have arrived already. The thread shows it once the connection is back", { durationMs: 8000 });
    return isOut;
  };
  const handleEditUnsent = async (message: Unsent) => {
    const aside = takeOutUnsent(message) && (await editInBox(message.threadId, toDraft(message.content)));
    if (aside) notify(aside);
  };

  return { takeOutUnsent, handleEditUnsent };
}
