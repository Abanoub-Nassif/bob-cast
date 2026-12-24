function open() {
  chrome.tabs.create({ url: chrome.runtime.getURL('probe.html') });
}
chrome.runtime.onInstalled.addListener(open);
chrome.runtime.onStartup.addListener(open);
setTimeout(open, 1500);
