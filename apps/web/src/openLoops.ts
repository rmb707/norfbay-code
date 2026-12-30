export const openLoops = (projectId: string) => {
  window.dispatchEvent(new CustomEvent("nb-open-loops", { detail: projectId }));
};
