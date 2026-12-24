// Presentation only. iPadOS can request a desktop site and report MacIntel.
(() => {
  const mac = navigator.platform.startsWith('Mac');
  const ios = /iPhone|iPad|iPod/.test(navigator.userAgent) || (mac && navigator.maxTouchPoints > 1);
  if (ios) document.documentElement.dataset.apple = 'ios-web';
  else if (mac) document.documentElement.dataset.apple = window.ipc ? 'macos' : 'macos-web';
})();
