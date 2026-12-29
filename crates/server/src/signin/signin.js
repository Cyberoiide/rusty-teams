'use strict';

const TOKEN_KEY = 'teams-server-token';
const RECONNECT_MS = 2000;
const UNAUTHORIZED = 4401;
// The server drops longer text whole.
const MAX_TEXT_BYTES = 4096;
// Named keys go as `key` events; Enter carries '\r' so it submits a form, as a real key does.
const NAMED_KEYS = {
  Enter: '\r', Tab: '', Backspace: '', Escape: '',
  ArrowLeft: '', ArrowUp: '', ArrowRight: '', ArrowDown: '',
};
const BUTTONS = { 0: 'left', 2: 'right' };

const form = document.getElementById('token-form');
const tokenField = document.getElementById('token');
const statusLine = document.getElementById('status');
const screen = document.getElementById('screen');
// Fits a phone; `point` maps clicks from the displayed size. The CSP refuses inline styles.
screen.style.maxWidth = '100%';
let socket = null;

tokenField.value = sessionStorage.getItem(TOKEN_KEY) || '';

// Not in the background: while someone looks, the sign-in may ask their phone.
function connect() {
  if (document.hidden) return;
  const token = sessionStorage.getItem(TOKEN_KEY);
  if (!token) {
    statusLine.textContent = 'Enter the web token';
    return;
  }
  const url = new URL('signin/ws', location.href);
  url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const ws = new WebSocket(url);
  socket = ws;
  ws.onopen = () => {
    ws.send(JSON.stringify({ type: 'auth', token }));
    statusLine.textContent = 'Connecting';
  };
  ws.onmessage = (event) => {
    const message = JSON.parse(event.data);
    if (message.type === 'status') {
      // While the server signs in by itself there is no login to show.
      const line = message.signed_in ? 'Signed in'
        : message.repairing ? 'Signing in'
          : message.number ? `Enter ${message.number} in your Authenticator app` : 'Sign in below';
      // A screen reader says it again whenever it is set.
      if (statusLine.textContent !== line) statusLine.textContent = line;
      if (message.signed_in || message.repairing) screen.removeAttribute('src');
    } else if (message.type === 'frame') {
      screen.src = 'data:image/jpeg;base64,' + message.data;
    }
  };
  ws.onclose = (event) => {
    if (socket === ws) socket = null;
    screen.removeAttribute('src');
    if (event.code === UNAUTHORIZED) {
      statusLine.textContent = 'Wrong token';
      return;
    }
    statusLine.textContent = 'Disconnected, reconnecting';
    setTimeout(() => { if (!socket) connect(); }, RECONNECT_MS);
  };
}

form.addEventListener('submit', (event) => {
  event.preventDefault();
  sessionStorage.setItem(TOKEN_KEY, tokenField.value);
  if (socket) socket.close();
  connect();
});

function send(message) {
  if (socket && socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message));
}

// Cut at a character boundary so the UTF-8 form fits MAX_TEXT_BYTES.
function sendText(text) {
  const encoder = new TextEncoder();
  let bytes = 0;
  let kept = '';
  for (const character of text) {
    bytes += encoder.encode(character).length;
    if (bytes > MAX_TEXT_BYTES) break;
    kept += character;
  }
  if (kept) send({ type: 'text', text: kept });
}

// From the displayed size of the image to its own pixels.
function point(event) {
  const box = screen.getBoundingClientRect();
  return {
    x: (event.clientX - box.left) * screen.naturalWidth / box.width,
    y: (event.clientY - box.top) * screen.naturalHeight / box.height,
  };
}

function mouse(kind) {
  return (event) => {
    if (!(event.button in BUTTONS)) return;
    event.preventDefault();
    if (kind === 'down') screen.focus();
    send({ type: 'mouse', event: kind, ...point(event), button: BUTTONS[event.button] });
  };
}

screen.addEventListener('pointerdown', mouse('down'));
screen.addEventListener('pointerup', mouse('up'));
screen.addEventListener('pointermove', (event) => send({ type: 'mouse', event: 'move', ...point(event) }));
screen.addEventListener('contextmenu', (event) => event.preventDefault());
screen.addEventListener('dragstart', (event) => event.preventDefault());
screen.addEventListener('wheel', (event) => {
  event.preventDefault();
  const unit = event.deltaMode === 1 ? 16 : 1;
  send({ type: 'mouse', event: 'wheel', ...point(event), dx: event.deltaX * unit, dy: event.deltaY * unit });
}, { passive: false });

screen.addEventListener('keydown', (event) => {
  if (event.key in NAMED_KEYS) {
    event.preventDefault();
    send({ type: 'key', event: 'down', key: event.key, code: event.code, text: NAMED_KEYS[event.key] });
    return;
  }
  // AltGr reports Ctrl on Windows, and it types characters such as '@'.
  const shortcut = (event.ctrlKey || event.metaKey) && !event.getModifierState('AltGraph');
  if ([...event.key].length === 1 && !shortcut) {
    event.preventDefault();
    sendText(event.key);
  }
});
screen.addEventListener('keyup', (event) => {
  if (!(event.key in NAMED_KEYS)) return;
  event.preventDefault();
  send({ type: 'key', event: 'up', key: event.key, code: event.code });
});
// A pasted password goes in as text.
document.addEventListener('paste', (event) => {
  if (document.activeElement !== screen) return;
  event.preventDefault();
  sendText(event.clipboardData.getData('text'));
});

document.addEventListener('visibilitychange', () => {
  if (document.hidden) socket?.close();
  else if (!socket) connect();
});

connect();
