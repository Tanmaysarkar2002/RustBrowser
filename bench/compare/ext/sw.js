// Present only so the driver can call chrome.tabs.discard (what Memory Saver uses) from this worker.
self.discardBackground = async () => {
  const tabs = await chrome.tabs.query({});
  const out = [];
  for (const t of tabs) if (!t.active) { try { await chrome.tabs.discard(t.id); out.push(t.title); } catch (e) { out.push('ERR ' + e.message); } }
  return out;
};
