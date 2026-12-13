const box = document.getElementById("catch");
chrome.storage.local.get({ catchDownloads: true }, (v) => { box.checked = v.catchDownloads; });
box.addEventListener("change", () => chrome.storage.local.set({ catchDownloads: box.checked }));
