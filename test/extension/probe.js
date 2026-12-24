function report(m) {
  document.getElementById('out').textContent += m + "\n";
  fetch('http://127.0.0.1:8099/log?m=' + encodeURIComponent(m)).catch(function () {});
}
report('probe loaded; typeof chrome.cast = ' + typeof chrome.cast);
function onApi() {
  report('cast api available');
  try {
    chrome.cast.getAvailableReceivers(function (list) {
      report('RECEIVERS ' + JSON.stringify(list.map(function (r) { return { name: r.friendlyName, id: r.receiverId }; })));
    });
  } catch (e) { report('getAvailableReceivers throw ' + e.message); }
  var sr = new chrome.cast.SessionRequest(chrome.cast.media.DEFAULT_MEDIA_RECEIVER_APP_ID);
  chrome.cast.initialize(sr, function () {
    report('initialize ok');
    setTimeout(function () {
      try {
        chrome.cast.requestSession(function (s) {
          report('SESSION STARTED on ' + s.receiver.friendlyName);
        }, function (e) { report('requestSession error ' + JSON.stringify(e)); });
      } catch (e) { report('requestSession throw ' + e.message); }
    }, 2000);
  }, function (e) { report('initialize error ' + JSON.stringify(e)); });
}
if (typeof chrome.cast !== 'undefined' && chrome.cast.isAvailable) {
  setTimeout(onApi, 500);
} else {
  window.__onGCastApiAvailable = function (ok) {
    report('__onGCastApiAvailable ' + ok);
    if (ok) setTimeout(onApi, 800);
  };
}
setTimeout(function () {
  if (typeof chrome.cast !== 'undefined') {
    try {
      chrome.cast.getAvailableReceivers(function (list) {
        report('RECEIVERS(late) ' + JSON.stringify(list.map(function (r) { return r.friendlyName; })));
      });
    } catch (e) {}
  }
}, 12000);
