// NEXORA X Downloader — catches Chrome downloads and sends them to the
// NEXORA X desktop app through its native messaging host.
const HOST = "com.nexora.x";

async function enabled() {
  const { catchDownloads } = await chrome.storage.local.get({ catchDownloads: true });
  return catchDownloads;
}

async function sendToApp(payload) {
  // Attach cookies for the URL so downloads behind a login still work.
  try {
    const cookies = await chrome.cookies.getAll({ url: payload.url });
    if (cookies.length) {
      payload.cookie = cookies.map((c) => `${c.name}=${c.value}`).join("; ");
    }
  } catch (e) { /* cookies are best-effort */ }
  return new Promise((resolve) => {
    chrome.runtime.sendNativeMessage(HOST, payload, (resp) => {
      resolve(!chrome.runtime.lastError && resp && resp.ok);
    });
  });
}

// Catch downloads Chrome starts and hand them to NEXORA X instead.
chrome.downloads.onCreated.addListener(async (item) => {
  if (!(await enabled())) return;
  const url = item.finalUrl || item.url || "";
  if (!/^https?:\/\//i.test(url)) return;
  const filename = (item.filename || "").split(/[\\/]/).pop() || "";
  const ok = await sendToApp({ url, filename, referrer: item.referrer || "" });
  if (ok) {
    // App has it — stop Chrome's own copy.
    try { await chrome.downloads.cancel(item.id); } catch (e) {}
    try { await chrome.downloads.erase({ id: item.id }); } catch (e) {}
  }
  // If the app is unreachable, Chrome's download continues untouched.
});

// Right-click any link -> "Download with NEXORA X".
chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.create({
    id: "nexora-download",
    title: "Download with NEXORA X",
    contexts: ["link"],
  });
});

chrome.contextMenus.onClicked.addListener(async (info) => {
  if (info.menuItemId !== "nexora-download" || !info.linkUrl) return;
  await sendToApp({ url: info.linkUrl, filename: "", referrer: info.pageUrl || "" });
});
