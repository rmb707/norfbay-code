// Kimi, GLM, DeepSeek and Mistral can be added from the first screen. Nothing here is sent to any of them: no provider with
// one of their addresses is saved.
export const options = { projects: 1, threads: 1, messages: 0, onboarded: false };

export default async function ({ sandbox, chrome, check }) {
  const { api } = sandbox;
  const shot = async (page, name) => void (process.env.E2E_SHOTS && (await page.shot(`${process.env.E2E_SHOTS}/${name}.jpg`)));
  const form = "document.querySelector('[data-provider-editor]')";
  const value = (type) => `${form}?.querySelector('input[type=${type}]')?.value`;

  for (const size of ["desktop", "phone"]) {
    const page = await chrome.page(sandbox.base, size);
    const choose = async (name) => {
      await page.goto("/");
      await page.until("document.querySelector('[data-onboarding=agent] details')", 15_000);
      await page.ev("document.querySelectorAll('[data-onboarding] details').forEach((more) => (more.open = true))");
      const button = `[...document.querySelectorAll('[data-onboarding] button')].find((b) => b.innerText.trim() === '${name}')`;
      await page.until(button);
      await page.ev(`${button}.scrollIntoView({ block: 'center' })`);
      if (name === "Kimi API") await shot(page, `first-run-keys-${size}`);
      await page.ev(`${button}.click()`);
      return page.until(form, 10_000);
    };
    check(`${size}: the first screen leads to the form for a maker`, await choose("Kimi API"));
    check(`${size}: with its address and model filled in`, await page.until(`${value("url")} === 'https://api.moonshot.ai/v1' && [...${form}.querySelectorAll('input')].some((i) => i.value === 'kimi-k3.1-pro')`));
    await page.until("document.activeElement?.type === 'password'");
    await page.ev(`[...${form}.querySelectorAll('[role=radio]')].find((b) => b.innerText === 'China').click()`);
    check(`${size}: an account in China has its own address, and its own page for keys`, await page.until(`${value("url")} === 'https://api.moonshot.cn/v1' && ${form}.querySelector('a').href === 'https://platform.kimi.com/console/api-keys'`));
    await shot(page, `add-kimi-${size}`);
    await page.ev(`${form}.querySelector('button[type=submit]').click()`);
    check(`${size}: it isn't saved without a key`, await page.until(`${form} && document.body.innerText.includes('Paste your API key')`));

    await choose("GLM Coding Plan");
    check(`${size}: the plan of GLM goes through Claude Code, and says that it has to be there`, await page.until(`${form}.querySelector('select').value === 'claude_cli' && ${form}.innerText.includes('has to be installed on this computer') && ${value("url")} === 'https://api.z.ai/api/anthropic'`));
    await shot(page, `add-glm-plan-${size}`);
    await page.close();
  }

  const plan = { display_name: "GLM", driver: "open_ai_compat", enabled: true, base_url: "https://api.z.ai/api/coding/paas/v4", default_model: "glm-5.4", allowed_models: [] };
  const refused = await api("POST", "/api/settings/providers", plan).catch((error) => String(error));
  check("the plan can't be saved for anything but Claude Code", String(refused).includes("only works through Claude Code"), refused);
}
