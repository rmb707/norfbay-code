export const options = { projects: 1, threads: 2, messages: 4 };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads: [leader] } = sandbox.projects[0];
  await sandbox.api("PATCH", `/api/threads/${leader.id}`, { mode: "lead" });
  const { thread } = await sandbox.api("POST", `/api/projects/${project.id}/threads`, { title: "Check labels", led_by: leader.id });
  await sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: "[[slow]] [[long]] Check the labels" });
  const phone = await chrome.page(sandbox.base, "phone");
  const turn = async (landscape) => {
    await phone.send("Emulation.setDeviceMetricsOverride", {
      width: landscape ? 844 : 390, height: landscape ? 390 : 844, mobile: true, deviceScaleFactor: 2,
    });
    check("the layout switches", await phone.until(`!!document.querySelector("[data-phone-header]") === ${!landscape}`), await phone.ev("[innerWidth, document.querySelector('[data-led-panel]')?.dataset.ledPanel]"));
    await phone.settled();
  };
  await phone.goto(`/?project=${project.id}&thread=${leader.id}`);
  await phone.until("document.querySelector('[data-led-fold]')");
  await phone.click(".nb-composer-input");
  await phone.type("Check the title");
  await phone.ev("window.box = document.querySelector('.nb-composer-input'); box.setSelectionRange(2, 5)");
  await turn(true);
  check("rotation keeps focus and the selected part of the draft", await phone.ev("box === document.activeElement && box.selectionStart === 2 && box.selectionEnd === 5"));
  await turn(false);
  await phone.click("[data-led-fold]");
  await phone.click("[data-broadcast-toggle]");
  await phone.click("[data-broadcast-text]");
  await phone.type("Keep this for everyone");
  await turn(true);
  await turn(false);
  check("Message threads stays open with its unsent text", await phone.ev(`document.querySelector('[data-broadcast-text]')?.value === "Keep this for everyone"`));
  await phone.emit(leader.id, { type: "meta", provider_id: "mock", model: "mock-1", started: true });
  const status = "document.querySelector('[data-header-live-working]')";
  await phone.until(status);
  const name = await phone.ev(`${status}.innerText.trim()`);
  const tree = await phone.send("Accessibility.getFullAXTree");
  const title = await phone.ev("document.querySelector('[data-header-thread-title]').innerText.trim()");
  const names = tree.nodes.filter(node => node.role?.value === "button").map(node => node.name?.value);
  check("the title button names the live state", !!name && names.some(text => text?.includes(name) && text.includes(title)), { title, name, names: names.slice(0, 4) });
  check("no page errors", !phone.errors.length, phone.errors);
}
