// Microsoft's sign-in with the Authenticator app, on the page of `origin`: gives the number to enter
// in the app, else null. An untouched password page is sent on to the app ("Use an app instead"),
// which makes the owner's phone ask: once in ten minutes, also when the page loads again after a
// wrong password.
((origin) => {
  if (location.origin !== origin) return null;
  const seen = (selector) => {
    const node = document.querySelector(selector);
    return node && !node.closest('.moveOffScreen, [aria-hidden="true"]') && node.getClientRects().length > 0 ? node : null;
  };
  // Without a password, and after one.
  const sign = seen('#idRemoteNGC_DisplaySign') || seen('#idRichContext_DisplaySign');
  const number = sign ? sign.textContent.trim() : '';
  if (/^\d{1,3}$/.test(number)) return number;
  const link = seen('#idA_PWD_SwitchToRemoteNGC');
  const box = seen('input[name="passwd"]');
  const KEY = 'rusty-teams.asked-app';
  if (link && box && !box.value && !(Date.now() - Number(sessionStorage.getItem(KEY)) < 600000)) {
    sessionStorage.setItem(KEY, String(Date.now()));
    link.click();
  }
  return null;
})
