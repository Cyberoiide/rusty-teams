// Microsoft's sign-in with the Authenticator app, on the page of `origin`: gives the number to enter
// in the app, `true` when it asked the owner's phone, else null. It asks only with `mayAsk`: from a
// password page nobody typed in ("Use an app instead"), or from the page that comes instead once the
// app was used before. In another language than English that one waits for the user, as its button
// can also send a code by text message.
((origin, mayAsk) => {
  if (location.origin !== origin) return null;
  const seen = (selector) => {
    const node = document.querySelector(selector);
    return node && !node.closest('.moveOffScreen, [aria-hidden="true"]') && node.getClientRects().length > 0 ? node : null;
  };
  // Without a password, and after one.
  const sign = seen('#idRemoteNGC_DisplaySign') || seen('#idRichContext_DisplaySign');
  const number = sign ? sign.textContent.trim() : '';
  if (/^\d{1,3}$/.test(number)) return number;
  const box = seen('input[name="passwd"]');
  const ask = box ? !box.value && seen('#idA_PWD_SwitchToRemoteNGC') : seen('#idSIButton9[value="Send notification"]');
  if (!mayAsk || !ask) return null;
  ask.click();
  return true;
})
