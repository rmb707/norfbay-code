/**
 * One wallet for the website and the computer it is connected to.
 *
 * The computer's wallet is the one shown, because the work there is paid from it. A key added
 * while connected is also kept in this browser, so the private chat uses the same balance.
 */
import { createDaemonWalletBridge } from "../daemonTransport";
import type { NBRouterWalletBridge } from "./contracts";
import { createBrowserWalletBridge, savedAccountKey } from "./nbrouterClient";

export function createSharedWalletBridge(): NBRouterWalletBridge {
  const computer = createDaemonWalletBridge();

  /** Never replaces another account's key, and nothing waits for it. */
  const keepHere = async (accountKey: string) => {
    try {
      const { routerUrl } = await computer.getStatus();
      if (!savedAccountKey(routerUrl)) await createBrowserWalletBridge(routerUrl).importAccountKey(accountKey);
    } catch {
      // The computer has the key, and this browser can still be given it by hand.
    }
  };

  return {
    ...computer,
    async importAccountKey(accountKey) {
      const status = await computer.importAccountKey(accountKey);
      void keepHere(accountKey.trim());
      return status;
    },
  };
}
