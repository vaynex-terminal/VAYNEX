// Saves the CME file a VAYNEX loading page (vaynex-cme.html#<file address>) asks for.
// The address comes from the page, so this file never changes between requests: Edge keeps
// running an older copy of a helper, which used to fetch the file of the request before.
const ALLOWED = ["https://www.cmegroup.com/daily_bulletin/", "http://127.0.0.1:"];
const taken = new Set();

function wanted(address) {
  if (!address || !address.startsWith("file:///")) return null;
  const at = address.indexOf("/vaynex-cme.html#");
  if (at < 0) return null;
  const mark = address.slice(address.indexOf("#") + 1);
  if (mark.includes("&")) return null; // already being fetched, or failed
  const file = decodeURIComponent(mark);
  return ALLOWED.some(a => file.startsWith(a)) ? file : null;
}

// Tells the page how it goes through the part of its address after "&".
const tell = (tab, page, state) =>
  chrome.tabs.update(tab, { url: page + "&" + state }).catch(() => {});

async function check(tab) {
  const page = tab.url;
  const file = wanted(page);
  if (!file || taken.has(tab.id)) return;
  taken.add(tab.id);
  // before the request: a slow server answers it late, and the page would think nobody works
  await tell(tab.id, page, "loading");
  let id;
  try {
    id = await chrome.downloads.download({ url: file, saveAs: false });
  } catch {
    return tell(tab.id, page, "failed");
  }
  let over = false;
  const finish = async state => {
    if (over || !state || state === "in_progress") return;
    over = true;
    chrome.downloads.onChanged.removeListener(changed);
    const now = await chrome.tabs.get(tab.id).catch(() => null);
    if (!now?.url?.startsWith(page)) return; // the user went elsewhere in this tab
    if (state === "complete") await chrome.tabs.remove(tab.id).catch(() => {});
    else await tell(tab.id, page, "failed");
  };
  const changed = e => { if (e.id === id) finish(e.state?.current); };
  chrome.downloads.onChanged.addListener(changed);
  const [d] = await chrome.downloads.search({ id });
  if (d) finish(d.state);
}

const scan = () => chrome.tabs.query({}).then(tabs => tabs.forEach(check));
chrome.runtime.onInstalled.addListener(scan);
chrome.runtime.onStartup.addListener(scan);
chrome.tabs.onUpdated.addListener((_, change, tab) => { if (change.url || change.status) check(tab); });
chrome.tabs.onRemoved.addListener(id => taken.delete(id));
