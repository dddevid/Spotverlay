const isTauri = Boolean(window.__TAURI__ && window.__TAURI__.event && window.__TAURI__.core);

const card = document.getElementById('card');
const artEl = document.getElementById('art');
const artWrap = document.getElementById('artWrap');
const titleEl = document.getElementById('title');
const artistEl = document.getElementById('artist');

const VALID_POSITIONS = new Set(['top-left', 'top-right', 'bottom-left', 'bottom-right']);
const VALID_ANIMATIONS = new Set(['fade', 'slide']);

const params = new URLSearchParams(window.location.search);
const positionOverride = VALID_POSITIONS.has(params.get('position')) ? params.get('position') : null;
const animationOverride = VALID_ANIMATIONS.has(params.get('animation')) ? params.get('animation') : null;
const alwaysVisibleParam = params.get('alwaysVisible');
const alwaysVisibleOverride =
  alwaysVisibleParam === 'true' || alwaysVisibleParam === '1'
    ? true
    : alwaysVisibleParam === 'false' || alwaysVisibleParam === '0'
      ? false
      : null;

let localHideTimer = null;

function setArtwork(thumbnailUrl) {
  if (!thumbnailUrl) {
    artEl.removeAttribute('src');
    artWrap.classList.add('no-art');
    return;
  }
  artEl.onerror = () => {
    artEl.removeAttribute('src');
    artWrap.classList.add('no-art');
  };
  artEl.onload = () => {
    artWrap.classList.remove('no-art');
  };
  artEl.src = thumbnailUrl;
}

function showCard() {
  void card.offsetWidth;
  card.classList.add('show');
}

function hideCard() {
  void card.offsetWidth;
  card.classList.remove('show');
}

function handleNowPlaying(data) {
  titleEl.textContent = data.title || 'Unknown title';
  artistEl.textContent = data.artist || '\u00A0';
  setArtwork(data.thumbnailUrl);
  card.classList.toggle('playing', !!data.playing);

  if (!isTauri && alwaysVisibleOverride === true && data.title) {
    showCard();
  } else if (!isTauri && alwaysVisibleOverride === false && data.title) {
    showCard();
    clearTimeout(localHideTimer);
    localHideTimer = setTimeout(() => hideCard(), 4000);
  }
}

function applySettings(settings) {
  const wasShowing = card.classList.contains('show');
  const pos = positionOverride || settings.position || 'top-right';
  const anim = animationOverride || settings.animation || 'fade';

  document.body.className = '';
  document.body.classList.add(`pos-${pos}`);
  document.body.classList.add(`anim-${anim}`);
  if (wasShowing) {
    card.classList.add('show');
  }
}

async function initTauri() {
  const { listen } = window.__TAURI__.event;
  const { invoke } = window.__TAURI__.core;

  await Promise.all([
    listen('now-playing', (event) => handleNowPlaying(event.payload)),
    listen('show-card', () => showCard()),
    listen('hide-card', () => hideCard()),
    listen('settings-updated', (event) => applySettings(event.payload)),
  ]);

  const initial = await invoke('get_overlay_state');
  applySettings(initial.settings);
  if (initial.payload) {
    handleNowPlaying(initial.payload);
    if (initial.cardVisible || initial.settings.alwaysOnTop) {
      showCard();
    }
  }
}

function initBrowser() {
  const es = new EventSource('/events');

  es.addEventListener('settings-updated', (event) => {
    try {
      applySettings(JSON.parse(event.data));
    } catch (_) {}
  });

  es.addEventListener('now-playing', (event) => {
    try {
      handleNowPlaying(JSON.parse(event.data));
    } catch (_) {}
  });

  es.addEventListener('show-card', () => {
    showCard();
    if (alwaysVisibleOverride === false) {
      clearTimeout(localHideTimer);
      localHideTimer = setTimeout(() => hideCard(), 4000);
    }
  });

  es.addEventListener('hide-card', () => {
    if (alwaysVisibleOverride === true) {
      return;
    }
    hideCard();
  });
}

if (isTauri) {
  initTauri();
} else {
  initBrowser();
}
