const { invoke } = window.__TAURI__.core;

let currentSettings = {};
let serverStatus = { running: false, port: 8765, url: 'http://127.0.0.1:8765', error: null };

const switchDesktopEl = document.getElementById('switchDesktopOverlay');
const toggleDesktopRow = document.getElementById('toggleDesktopOverlay');
const switchAlwaysEl = document.getElementById('switchAlwaysOnTop');
const toggleAlwaysRow = document.getElementById('toggleAlwaysOnTop');
const switchHttpEl = document.getElementById('switchHttpServer');
const toggleHttpRow = document.getElementById('toggleHttpServer');

const httpPanel = document.getElementById('httpPanel');
const httpPortInput = document.getElementById('httpPortInput');
const httpUrlDisplay = document.getElementById('httpUrlDisplay');
const btnCopyUrl = document.getElementById('btnCopyUrl');
const httpStatusPill = document.getElementById('httpStatusPill');
const httpStatusText = document.getElementById('httpStatusText');
const httpErrorEl = document.getElementById('httpError');

const posBtns = document.querySelectorAll('.pos-btn');
const animBtns = document.querySelectorAll('.seg-btn');
const saveFeedback = document.getElementById('saveFeedback');

let feedbackTimer = null;
let copyTimer = null;

function sanitizePort(raw) {
  const parsed = Number.parseInt(raw, 10);
  if (Number.isNaN(parsed) || parsed < 1024 || parsed > 65535) {
    return 8765;
  }
  return parsed;
}

function renderHttpPanel() {
  const enabled = !!currentSettings.httpServerEnabled;
  const port = sanitizePort(httpPortInput.value || currentSettings.httpServerPort || 8765);
  httpUrlDisplay.value = `http://127.0.0.1:${port}`;
  httpPanel.classList.toggle('visible', enabled || Boolean(serverStatus.error));

  httpStatusPill.classList.remove('running', 'pending', 'error');
  httpErrorEl.classList.remove('visible');
  httpErrorEl.textContent = '';

  if (serverStatus.error && enabled) {
    httpStatusPill.classList.add('error');
    httpStatusText.textContent = 'Error';
    httpErrorEl.textContent = `Could not start server: ${serverStatus.error}`;
    httpErrorEl.classList.add('visible');
  } else if (enabled && serverStatus.running && serverStatus.port === port) {
    httpStatusPill.classList.add('running');
    httpStatusText.textContent = 'Running';
  } else if (enabled) {
    httpStatusPill.classList.add('pending');
    httpStatusText.textContent = 'Save to apply';
  } else {
    httpStatusText.textContent = 'Stopped';
  }
}

async function init() {
  currentSettings = await invoke('get_settings');
  serverStatus = await invoke('get_http_server_status');

  const desktopEnabled = currentSettings.desktopOverlay !== false;
  currentSettings.desktopOverlay = desktopEnabled;
  switchDesktopEl.classList.toggle('on', desktopEnabled);

  switchAlwaysEl.classList.toggle('on', !!currentSettings.alwaysOnTop);

  const httpEnabled = !!currentSettings.httpServerEnabled;
  currentSettings.httpServerEnabled = httpEnabled;
  switchHttpEl.classList.toggle('on', httpEnabled);

  const port = sanitizePort(currentSettings.httpServerPort || 8765);
  currentSettings.httpServerPort = port;
  httpPortInput.value = String(port);

  selectPosition(currentSettings.position || 'top-right');
  selectAnimation(currentSettings.animation || 'fade');
  renderHttpPanel();
}

toggleDesktopRow.addEventListener('click', () => {
  currentSettings.desktopOverlay = !currentSettings.desktopOverlay;
  switchDesktopEl.classList.toggle('on', currentSettings.desktopOverlay);
});

toggleAlwaysRow.addEventListener('click', () => {
  currentSettings.alwaysOnTop = !currentSettings.alwaysOnTop;
  switchAlwaysEl.classList.toggle('on', currentSettings.alwaysOnTop);
});

toggleHttpRow.addEventListener('click', () => {
  currentSettings.httpServerEnabled = !currentSettings.httpServerEnabled;
  switchHttpEl.classList.toggle('on', currentSettings.httpServerEnabled);
  if (!currentSettings.httpServerEnabled) {
    serverStatus.error = null;
  }
  renderHttpPanel();
});

httpPortInput.addEventListener('input', () => {
  const parsed = Number.parseInt(httpPortInput.value, 10);
  if (!Number.isNaN(parsed) && parsed >= 1 && parsed <= 65535) {
    currentSettings.httpServerPort = parsed;
    httpUrlDisplay.value = `http://127.0.0.1:${parsed}`;
  }
  renderHttpPanel();
});

btnCopyUrl.addEventListener('click', async () => {
  const url = httpUrlDisplay.value;
  try {
    await navigator.clipboard.writeText(url);
  } catch (_) {
    httpUrlDisplay.select();
    document.execCommand('copy');
  }
  clearTimeout(copyTimer);
  btnCopyUrl.textContent = 'Copied';
  btnCopyUrl.classList.add('copied');
  copyTimer = setTimeout(() => {
    btnCopyUrl.textContent = 'Copy';
    btnCopyUrl.classList.remove('copied');
  }, 1500);
});

posBtns.forEach((btn) => {
  btn.addEventListener('click', () => {
    selectPosition(btn.dataset.pos);
  });
});

animBtns.forEach((btn) => {
  btn.addEventListener('click', () => {
    selectAnimation(btn.dataset.anim);
  });
});

function selectPosition(pos) {
  currentSettings.position = pos;
  posBtns.forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.pos === pos);
  });
}

function selectAnimation(anim) {
  currentSettings.animation = anim;
  animBtns.forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.anim === anim);
  });
}

document.getElementById('btnSave').addEventListener('click', async () => {
  const port = sanitizePort(httpPortInput.value);
  currentSettings.httpServerPort = port;
  httpPortInput.value = String(port);

  serverStatus = await invoke('save_settings', {
    newSettings: {
      firstRun: currentSettings.firstRun,
      alwaysOnTop: !!currentSettings.alwaysOnTop,
      position: currentSettings.position,
      animation: currentSettings.animation,
      desktopOverlay: !!currentSettings.desktopOverlay,
      httpServerEnabled: !!currentSettings.httpServerEnabled,
      httpServerPort: port,
    },
  });

  renderHttpPanel();

  clearTimeout(feedbackTimer);
  saveFeedback.classList.add('visible');
  feedbackTimer = setTimeout(() => {
    saveFeedback.classList.remove('visible');
  }, 2000);
});

init();
