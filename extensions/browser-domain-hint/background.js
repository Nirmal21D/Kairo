const HINT_URL = "http://127.0.0.1:47821/local-browser-hint";

async function sendTabHint(tab) {
  if (!tab) return;
  if (tab.incognito) {
    await postHint({ domain: null, incognito: true });
    return;
  }
  if (!tab.url) return;
  try {
    const parsed = new URL(tab.url);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return;
    if (!parsed.hostname) return;
    await postHint({ domain: parsed.hostname, incognito: false });
  } catch {
    // Ignore non-standard internal URLs.
  }
}

async function postHint(payload) {
  try {
    await fetch(HINT_URL, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    });
  } catch {
    // Ignore when local telemetry-agent is stopped or paused.
  }
}

async function syncActiveTab() {
  const [tab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
  await sendTabHint(tab);
}

chrome.tabs.onActivated.addListener(() => { void syncActiveTab(); });
chrome.tabs.onUpdated.addListener((_id, changeInfo, tab) => {
  if (tab.active && changeInfo.url) void sendTabHint(tab);
});
chrome.windows.onFocusChanged.addListener(() => { void syncActiveTab(); });
