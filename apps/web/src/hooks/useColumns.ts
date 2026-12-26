import { useEffect, useState } from "react";

/** The least each column needs. They decide which columns fit beside each other. */
const CHAT_MIN = 400;
const SPLIT_CHAT_MIN = 680;
/** Each row of the sidebar has two buttons. Sized for a finger, they leave a narrow one no room for names. */
const ON_TOUCH = window.matchMedia("(hover: none)").matches;
export const SIDEBAR_MIN = ON_TOUCH ? 300 : 210;
export const SIDEBAR_MAX = 440;
export const PANEL_MIN = 360;

const STORAGE_KEY = "nb-code-layout-v1";
/** Where earlier versions kept the side panel's width, in pixels. */
const OLD_PANEL_KEY = "nb-code-workbench-width-v1";
/** The side panel keeps its share of the page, so a smaller window doesn't leave the thread with the loss. */
const DEFAULT = { sidebarWidth: ON_TOUCH ? 320 : 284, panelShare: 0.34 };

type Chosen = typeof DEFAULT;

function loadChosen(): Chosen {
  try {
    const { sidebarWidth, panelShare = Number(localStorage.getItem(OLD_PANEL_KEY)) / document.body.offsetWidth } = JSON.parse(
      localStorage.getItem(STORAGE_KEY) ?? "{}",
    );
    return {
      sidebarWidth: sidebarWidth >= SIDEBAR_MIN && sidebarWidth <= SIDEBAR_MAX ? sidebarWidth : DEFAULT.sidebarWidth,
      panelShare: panelShare > 0 && panelShare < 1 ? panelShare : DEFAULT.panelShare,
    };
  } catch {
    return DEFAULT;
  }
}

interface Shown {
  sidebarOpen: boolean;
  panelOpen: boolean;
  split: boolean;
}

const measurePage = () => ({ width: document.body.offsetWidth, height: document.body.offsetHeight });

/**
 * Shares the page between sidebar, thread and side panel. Without room for all three the sidebar becomes a
 * drawer over the page first, then the panel.
 */
function fit(chosen: Chosen, { width: page, height }: ReturnType<typeof measurePage>, { sidebarOpen, panelOpen, split }: Shown) {
  const compact = page < CHAT_MIN + PANEL_MIN;
  // Two threads side by side need the sidebar's room on a tablet.
  const chat = split && !compact ? SPLIT_CHAT_MIN : CHAT_MIN;
  const panelBeside = page >= chat + PANEL_MIN;
  const sidebarRoom = page - chat - (panelOpen && panelBeside ? PANEL_MIN : 0);
  // A phone on its side has so little height that the message box needs the full width, and a tablet held
  // upright has no room for readable names beside the thread.
  const threadAlone = page < 960 && (ON_TOUCH || height < 500);
  const sidebarBeside = !compact && !threadAlone && sidebarRoom >= SIDEBAR_MIN;
  const sidebarWidth = sidebarBeside ? Math.min(chosen.sidebarWidth, sidebarRoom) : page < 300 ? page : Math.min(340, page - 44);
  const panelRoom = page - (sidebarBeside && sidebarOpen ? sidebarWidth : 0) - chat;
  const panelWidth = panelBeside
    ? Math.max(PANEL_MIN, Math.min(Math.round(chosen.panelShare * page), panelRoom))
    : Math.min(page, 480);
  return {
    /** Room for one column only. */
    compact,
    /** False when the sidebar, or the panel, is a drawer over the page. */
    sidebarBeside,
    panelBeside,
    sidebarWidth,
    panelWidth,
    /** How wide each can be made without taking from the other one. */
    sidebarMax: Math.min(SIDEBAR_MAX, page - chat - (panelOpen && panelBeside ? panelWidth : 0)),
    panelMax: panelRoom,
  };
}

/** The widths of the columns: what was chosen, as far as the page has room for it. */
export function useColumns(shown: Shown) {
  const [chosen, setChosen] = useState(loadChosen);
  const [page, setPage] = useState(measurePage);

  useEffect(() => {
    // Follows the window and the zoom, which both change how many page pixels there are.
    const observer = new ResizeObserver(() => setPage(measurePage()));
    observer.observe(document.body);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify(chosen));
    } catch {
      // Without storage the widths last until reload.
    }
  }, [chosen]);

  return {
    ...fit(chosen, page, shown),
    pageWidth: page.width,
    setSidebarWidth: (width = DEFAULT.sidebarWidth) => setChosen((prev) => ({ ...prev, sidebarWidth: width })),
    setPanelWidth: (width = DEFAULT.panelShare * page.width) => setChosen((prev) => ({ ...prev, panelShare: width / page.width })),
  };
}
