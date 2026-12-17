<script setup>
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { act, api, download, query, upload as putFile } from '../api.js';
import { clock, isVideo, size } from '../format.js';
import { ask, askText, toast } from '../store.js';
import Icon from '../components/Icon.vue';
import Thumb from '../components/Thumb.vue';

const ALBUMS = '.albums';

// Which spaces have a gallery in this browser, and which folders of a space it shows: every space
// has one, with all its folders, until it is changed here. Kept in the browser only.
const SETTINGS_KEY = 'amana.gallery';
const settings = ref((() => { try { return JSON.parse(localStorage.getItem(SETTINGS_KEY) ?? '{}') ?? {}; } catch { return {}; } })());
const configuring = ref(false);
const folderChoices = ref({}); // space → the folders that hold pictures, read when the list is opened
const isOn = (name) => !settings.value[name]?.off;
const foldersOf = (name) => settings.value[name]?.folders ?? [];
function change(name, edit) {
  const one = { ...(settings.value[name] ?? {}) };
  edit(one);
  const next = { ...settings.value };
  if (Object.keys(one).length) next[name] = one; else delete next[name];
  settings.value = next;
  localStorage.setItem(SETTINGS_KEY, JSON.stringify(next));
}
const dirOf = (p) => (p.path.includes('/') ? p.path.slice(0, p.path.lastIndexOf('/')) : '');
// The folders chosen are those the pictures are in, not their subfolders; none chosen is all of them.
const inFolders = (name, list) => {
  const folders = foldersOf(name);
  return folders.length ? list.filter((p) => folders.includes(dirOf(p))) : list;
};
const galleries = computed(() => spaces.value.filter((s) => isOn(s.name)));
// The folders as a tree: every folder on the way to a picture, with what it holds in all.
const openDirs = ref(new Set());
const dirsOf = (list) => {
  const own = new Map();
  for (const p of list) own.set(dirOf(p), (own.get(dirOf(p)) ?? 0) + 1);
  const nodes = new Set();
  for (const d of own.keys()) { let x = d; while (x) { nodes.add(x); x = x.includes('/') ? x.slice(0, x.lastIndexOf('/')) : ''; } }
  if (own.has('')) nodes.add('');
  return { own, nodes: [...nodes].sort((x, y) => (x === '' ? -1 : y === '' ? 1 : x.localeCompare(y))) };
};
const within = (choice, dir) => [...choice.own.keys()].filter((d) => (dir === '' ? d === '' : d === dir || d.startsWith(dir + '/')));
const treeOf = (name) => {
  const choice = folderChoices.value[name];
  const visible = (dir) => { let x = dir; while (x.includes('/')) { x = x.slice(0, x.lastIndexOf('/')); if (!openDirs.value.has(name + '\u0000' + x)) return false; } return true; };
  return choice.nodes.filter(visible).map((dir) => {
    const subs = within(choice, dir);
    const shown = subs.filter((d) => isShown(name, d)).length;
    return {
      dir, label: dir.slice(dir.lastIndexOf('/') + 1) || 'Top of the space', depth: dir ? dir.split('/').length - 1 : 0,
      count: subs.reduce((n, d) => n + choice.own.get(d), 0),
      children: dir !== '' && choice.nodes.some((x) => x.startsWith(dir + '/')),
      state: shown === subs.length ? 'all' : shown === 0 ? 'none' : 'some',
    };
  });
};
const toggleOpen = (name, dir) => {
  const key = name + '\u0000' + dir, next = new Set(openDirs.value);
  if (!next.delete(key)) next.add(key);
  openDirs.value = next;
};
const isShown = (name, dir) => !foldersOf(name).length || foldersOf(name).includes(dir);
async function showFolders(name) {
  if (folderChoices.value[name]) { const { [name]: _, ...rest } = folderChoices.value; folderChoices.value = rest; return; }
  const list = await act(() => api('GET', '/api/photos?' + query({ space: name })));
  folderChoices.value = { ...folderChoices.value, [name]: dirsOf(list ?? []) };
}
function toggleSpace(name) {
  change(name, (o) => { if (o.off) delete o.off; else o.off = true; });
  if (space.value === name && !isOn(name)) openFirst();
  else if (!space.value && isOn(name)) openFirst();
}
// The eye of a folder shows it, with what is in it, or hides it. All shown is the same as no choice.
function toggleFolder(name, node) {
  const choice = folderChoices.value[name];
  const all = [...choice.own.keys()];
  const subs = within(choice, node.dir);
  const on = new Set(foldersOf(name).length ? foldersOf(name) : all);
  for (const d of subs) { if (node.state === 'all') on.delete(d); else on.add(d); }
  if (!on.size) { toast('Keep at least one folder, or turn the gallery off.'); return; }
  change(name, (o) => { if (on.size === all.length) delete o.folders; else o.folders = [...on].sort(); });
  if (space.value === name) load();
}
function openFirst() {
  space.value = galleries.value[0]?.name ?? null;
  attempts = 0; view.value = 'library'; selected.value = new Set(); close(); load();
}

const spaces = ref([]);
const space = ref(null);
const photos = ref([]);
const albums = ref([]);
const loaded = ref(false);
const view = ref('library'); // 'library', 'albums' or the id of an album
const shown = ref(-1);
const full = ref('');
const info = ref(false);
// The video of the motion photo being looked at: where it starts in the file (null: not one), and whether it plays.
const motion = ref(null);
const playing = ref(false);
// The name of the city where the picture was taken, from its position.
const place = ref('');
const selected = ref(new Set());
const picking = ref(false);
let fullToken = 0;
let token = 0;
let attempts = 0;
let timer;

const writable = computed(() => spaces.value.find((s) => s.name === space.value)?.owned);
const urlOf = (p) => '/api/files/download?' + query({ space: space.value, path: p.path });
const streamOf = (p, from = 0) => '/api/files/stream?' + query(from ? { space: space.value, path: p.path, from } : { space: space.value, path: p.path });
const thumbOf = (hash) => '/api/photos/thumbnail?' + query({ space: space.value, hash });
// When it was taken: the camera's date, else the file's.
const dateOf = (p) => (p.meta?.taken ? new Date(p.meta.taken) : new Date((p.modified || 0) * 1000));
const byHash = computed(() => new Map(photos.value.map((p) => [p.content_hash, p])));
const album = computed(() => albums.value.find((a) => a.id === view.value));

// What the grid and the viewer show: the whole library, or one album (its pictures that still exist).
const list = computed(() => (album.value
  ? album.value.items.map((h) => byHash.value.get(h)).filter(Boolean)
  : photos.value));
const current = computed(() => list.value[shown.value]);
const coverOf = (a) => byHash.value.get(a.cover) || byHash.value.get(a.items.find((h) => byHash.value.has(h)));
const count = (a) => a.items.filter((h) => byHash.value.has(h)).length;

const groups = computed(() => {
  if (album.value) return [{ key: 0, label: '', items: list.value.map((p, index) => ({ ...p, index })) }];
  const by = new Map();
  list.value.forEach((p, index) => {
    const d = dateOf(p);
    const key = d.getFullYear() * 100 + d.getMonth();
    if (!by.has(key)) by.set(key, { key, label: d.toLocaleDateString(undefined, { month: 'long', year: 'numeric' }), items: [] });
    by.get(key).items.push({ ...p, index });
  });
  return [...by.values()];
});

const facts = computed(() => {
  const p = current.value;
  if (!p) return [];
  const m = p.meta ?? {};
  const rows = [
    ['Taken', m.taken ? dateOf(p).toLocaleString() : null],
    ['Camera', m.camera], ['Lens', m.lens],
    ['Exposure', [m.exposure, m.aperture, m.focal_length, m.iso ? 'ISO ' + m.iso : null].filter(Boolean).join(' · ') || null],
    ['Duration', isVideo(p.name, p.meta) ? clock(m.duration) : null],
    ['Size', m.width ? `${m.width} × ${m.height} · ${size(p.size)}` : size(p.size)],
    ['Place', m.gps ? [place.value, `${m.gps[0].toFixed(5)}, ${m.gps[1].toFixed(5)}`].filter(Boolean).join(' · ') : null],
    ['File', p.path],
  ];
  return rows.filter(([, v]) => v);
});

// ----- Loading -----

// The thumbnails are made by the daemon as pictures arrive: ask again while some are missing.
async function load(quiet = false) {
  const mine = ++token;
  clearTimeout(timer);
  if (!quiet) { photos.value = []; albums.value = []; loaded.value = false; }
  if (!space.value) { loaded.value = true; return; }
  const [pictures, found] = await Promise.all([
    act(() => api('GET', '/api/photos?' + query({ space: space.value }))),
    loadAlbums(),
  ]);
  if (mine !== token) return;
  photos.value = inFolders(space.value, pictures ?? []).sort((a, b) => dateOf(b) - dateOf(a));
  albums.value = found;
  loaded.value = true;
  if (photos.value.some((p) => !p.thumbnail) && ++attempts < 20) timer = setTimeout(() => load(true), 4000);
}

// An album is a small file of the space (`.albums/<id>.json`): it is encrypted, kept in step and
// shared like the rest.
async function loadAlbums() {
  let files = [];
  try { files = await api('GET', '/api/files?' + query({ space: space.value, path: ALBUMS })); } catch { return []; }
  const read = await Promise.all(files.filter((f) => f.name.endsWith('.json')).map((f) => readAlbum(f.name.slice(0, -5)).catch(() => null)));
  return read.filter(Boolean).sort((a, b) => a.name.localeCompare(b.name));
}

async function readAlbum(id) {
  const res = await fetch('/api/files/download?' + query({ space: space.value, path: `${ALBUMS}/${id}.json` }), { credentials: 'same-origin' });
  if (!res.ok) throw new Error(`album ${id}: ${res.status}`);
  const a = await res.json();
  return { id, name: String(a.name || 'Untitled'), created: a.created || 0, cover: a.cover || null, items: Array.isArray(a.items) ? a.items.filter((h) => typeof h === 'string') : [] };
}

// Changes an album from what the node has now, not from what this page showed: the phone or another
// browser may have changed it since, and writing back a stale copy would undo their change.
async function updateAlbum(local, change) {
  let fresh;
  try { fresh = await readAlbum(local.id); } catch { fresh = { ...local, items: [...local.items] }; }
  change(fresh);
  if (!await saveAlbum(fresh)) return false;
  Object.assign(local, fresh);
  return true;
}

async function saveAlbum(a) {
  const body = new Blob([JSON.stringify({ name: a.name, created: a.created, cover: a.cover, items: a.items })], { type: 'application/json' });
  return act(() => putFile('/api/files/upload?' + query({ space: space.value, path: `${ALBUMS}/${a.id}.json` }), body, () => {}).then(() => true));
}

async function loadSpaces() {
  const list = await act(() => api('GET', '/api/spaces'));
  if (!list) return;
  spaces.value = list;
  space.value = galleries.value[0]?.name ?? null;
  await load();
}

function openSpace(name) { space.value = name; attempts = 0; view.value = 'library'; selected.value = new Set(); close(); load(); }

// ----- Albums -----

async function createAlbum(items = []) {
  const name = await askText('New album', '', 'Create', 'Album name');
  if (!name?.trim()) return null;
  const a = { id: crypto.randomUUID().slice(0, 8), name: name.trim(), created: Math.floor(Date.now() / 1000), cover: items[0] ?? null, items };
  if (!await saveAlbum(a)) return null;
  albums.value = [...albums.value, a].sort((x, y) => x.name.localeCompare(y.name));
  return a;
}

async function renameAlbum() {
  const a = album.value;
  const name = await askText('Rename the album', a.name, 'Save');
  if (name?.trim() && name.trim() !== a.name) await updateAlbum(a, (x) => { x.name = name.trim(); });
}

async function deleteAlbum() {
  const a = album.value;
  if (!await ask(`Delete the album “${a.name}”?`, 'The pictures stay in the space; only the album goes.', 'Delete', true)) return;
  if (await act(() => api('DELETE', '/api/files?' + query({ space: space.value, path: `${ALBUMS}/${a.id}.json` })))) {
    albums.value = albums.value.filter((x) => x.id !== a.id);
    view.value = 'albums';
  }
}

async function addToAlbum(target) {
  const hashes = [...selected.value];
  const a = target ?? await createAlbum(hashes);
  if (!a) return;
  if (hashes.some((h) => !a.items.includes(h))) {
    await updateAlbum(a, (x) => {
      x.items = [...x.items, ...hashes.filter((h) => !x.items.includes(h))];
      if (!x.cover) x.cover = x.items[0] ?? null;
    });
  }
  picking.value = false;
  selected.value = new Set();
}

async function removeFromAlbum() {
  const a = album.value;
  const gone = selected.value;
  selected.value = new Set();
  await updateAlbum(a, (x) => {
    x.items = x.items.filter((h) => !gone.has(h));
    if (gone.has(x.cover)) x.cover = x.items[0] ?? null;
  });
}

async function makeCover(p) {
  await updateAlbum(album.value, (x) => { x.cover = p.content_hash; });
}

// ----- Selection and viewer -----

function toggle(p) {
  const next = new Set(selected.value);
  next.has(p.content_hash) ? next.delete(p.content_hash) : next.add(p.content_hash);
  selected.value = next;
}

function tileClick(p, e) {
  if (selected.value.size || e.shiftKey || e.metaKey || e.ctrlKey) toggle(p);
  else show(p.index);
}

async function show(i) {
  if (i < 0 || i >= list.value.length) return;
  shown.value = i;
  const mine = ++fullToken;
  if (full.value) URL.revokeObjectURL(full.value);
  full.value = '';
  motion.value = null;
  playing.value = false;
  place.value = '';
  lookUp(list.value[i], mine);
  // A video is played where it is, in pieces, by the player: not fetched whole.
  if (isVideo(list.value[i].name, list.value[i].meta)) return;
  try {
    const res = await fetch(urlOf(list.value[i]), { credentials: 'same-origin' });
    if (!res.ok) {
      let message = res.statusText;
      try { message = (await res.json()).message || message; } catch { /* not JSON */ }
      throw new Error(message);
    }
    const url = URL.createObjectURL(await res.blob());
    if (mine === fullToken && shown.value === i) full.value = url;
    else URL.revokeObjectURL(url);
  } catch (e) {
    if (mine === fullToken) toast(e.message, true);
  }
}

// What the node tells of the picture beside its description: the city of its position, and where
// the video of a motion photo starts. Neither is worth an error: the picture is shown anyway.
async function lookUp(p, mine) {
  const gps = p.meta?.gps;
  if (gps) {
    const found = await api('GET', '/api/photos/place?' + query({ lat: gps[0], lon: gps[1] })).catch(() => null);
    if (mine === fullToken && found) place.value = [found.city, found.country].filter(Boolean).join(', ');
  }
  if (!isVideo(p.name, p.meta) && /\.jpe?g$/i.test(p.name)) {
    const found = await api('GET', '/api/photos/motion?' + query({ space: space.value, path: p.path })).catch(() => null);
    if (mine === fullToken && found?.start) motion.value = found.start;
  }
}

function close() {
  shown.value = -1;
  playing.value = false;
  fullToken++;
  if (full.value) URL.revokeObjectURL(full.value);
  full.value = '';
}

function key(e) {
  if (shown.value < 0) return;
  if (e.key === 'Escape') close();
  else if (e.key === 'ArrowRight') show(shown.value + 1);
  else if (e.key === 'ArrowLeft') show(shown.value - 1);
}

function go(v) { view.value = v; selected.value = new Set(); close(); }

onMounted(() => { loadSpaces(); window.addEventListener('keydown', key); });
onBeforeUnmount(() => { token++; clearTimeout(timer); window.removeEventListener('keydown', key); close(); });
</script>

<template>
  <div class="page-head">
    <div>
      <h1>{{ album ? album.name : 'Gallery' }}</h1>
      <div class="sub">
        <template v-if="album">{{ count(album) }} picture{{ count(album) === 1 ? '' : 's' }} · album of {{ space }}</template>
        <template v-else>{{ photos.length }} picture{{ photos.length === 1 ? '' : 's' }}{{ space ? ' in ' + space : '' }}</template>
      </div>
    </div>
    <div v-if="album && writable" class="row">
      <button class="btn" @click="renameAlbum"><Icon name="edit" :size="16" /> Rename</button>
      <button class="btn danger" @click="deleteAlbum"><Icon name="trash" :size="16" /> Delete album</button>
    </div>
    <button v-else-if="view === 'albums' && writable" class="btn primary" @click="createAlbum()"><Icon name="plus" :size="18" /> New album</button>
    <button v-else class="btn" :class="{ on: configuring }" @click="configuring = !configuring"><Icon name="wrench" :size="16" /> Galleries</button>
  </div>

  <div v-if="configuring" class="card">
    <div class="sub">Each space has its own gallery. Turn one off, or choose the folders it shows. Kept in this browser.</div>
    <div v-for="s in spaces" :key="s.name" class="gallery-space">
      <div class="row">
        <strong class="grow">{{ s.name }}</strong>
        <span class="sub">{{ !isOn(s.name) ? 'Off' : foldersOf(s.name).length ? foldersOf(s.name).length + ' folder' + (foldersOf(s.name).length === 1 ? '' : 's') : 'All folders' }}</span>
        <button v-if="isOn(s.name)" class="btn" title="Choose the folders" @click="showFolders(s.name)"><Icon name="folder" :size="16" /></button>
        <button class="btn" :class="{ primary: isOn(s.name) }" :title="isOn(s.name) ? 'Turn the gallery off' : 'Turn the gallery on'" @click="toggleSpace(s.name)">{{ isOn(s.name) ? 'On' : 'Off' }}</button>
      </div>
      <div v-if="isOn(s.name) && folderChoices[s.name]" class="gallery-folders">
        <div v-if="!folderChoices[s.name].nodes.length" class="sub">No picture in this space yet.</div>
        <div v-for="n in treeOf(s.name)" :key="n.dir" class="gallery-node" :style="{ marginLeft: n.depth * 18 + 'px' }">
          <button class="btn" :disabled="!n.children" @click="toggleOpen(s.name, n.dir)">{{ n.children ? (openDirs.has(s.name + '\u0000' + n.dir) ? '▾' : '▸') : '·' }}</button>
          <span class="grow"><Icon name="folder" :size="16" /> {{ n.label }} <small>{{ n.count }}</small></span>
          <span v-if="n.state === 'some'" class="sub">partly shown</span>
          <button class="btn" :class="{ primary: n.state !== 'none' }" :title="n.state === 'all' ? 'Hide this folder and what is in it' : 'Show this folder and what is in it'" @click="toggleFolder(s.name, n)">{{ n.state === 'none' ? 'Hidden' : n.state === 'all' ? 'Shown' : 'Some' }}</button>
        </div>
      </div>
    </div>
  </div>

  <div class="chips">
    <button v-for="s in galleries" :key="s.name" class="chip" :class="{ on: s.name === space }" @click="openSpace(s.name)">
      <Icon :name="s.owned ? 'folder' : 'lock'" :size="16" /> {{ s.name }}
    </button>
  </div>

  <div class="segment">
    <button :class="{ on: view === 'library' }" @click="go('library')">Library</button>
    <button :class="{ on: view === 'albums' || album }" @click="go('albums')">Albums <small>{{ albums.length }}</small></button>
    <button v-if="album" class="crumb on"><Icon name="chevron" :size="14" /> {{ album.name }}</button>
  </div>

  <div v-if="selected.size" class="bulk sticky">
    <span>{{ selected.size }} selected</span>
    <span class="grow"></span>
    <template v-if="writable">
      <button v-if="!album" class="btn primary" @click="picking = true"><Icon name="plus" :size="16" /> Add to album</button>
      <button v-else class="btn" @click="removeFromAlbum"><Icon name="x" :size="16" /> Remove from album</button>
    </template>
    <button class="btn" @click="selected = new Set()">Clear</button>
  </div>

  <!-- Albums -->
  <template v-if="view === 'albums'">
    <div v-if="albums.length" class="albums">
      <button v-for="a in albums" :key="a.id" class="album" @click="go(a.id)">
        <span class="cover">
          <img v-if="coverOf(a)?.thumbnail" :src="thumbOf(coverOf(a).content_hash)" :alt="a.name">
          <Icon v-else name="image" :size="34" />
        </span>
        <span class="aname">{{ a.name }}</span>
        <span class="muted">{{ count(a) }} picture{{ count(a) === 1 ? '' : 's' }}</span>
      </button>
    </div>
    <div v-else-if="loaded" class="card empty">
      <h3>No album yet</h3>
      <div>{{ writable ? 'Select pictures in the library and add them to a new album, or start an empty one.' : 'The owner of this space has not made any album.' }}</div>
      <div v-if="writable" class="row"><button class="btn primary" @click="createAlbum()"><Icon name="plus" :size="18" /> New album</button></div>
    </div>
  </template>

  <!-- Pictures: the library or one album -->
  <template v-else>
    <template v-for="g in groups" :key="g.key">
      <div v-if="g.label" class="month">{{ g.label }} <small>{{ g.items.length }}</small></div>
      <div class="photos">
        <button v-for="p in g.items" :key="p.content_hash + p.path" class="photo" :class="{ sel: selected.has(p.content_hash) }" :title="p.name" @click="tileClick(p, $event)">
          <img v-if="p.thumbnail" :src="thumbOf(p.content_hash)" :alt="p.name" loading="lazy">
          <span v-else-if="isVideo(p.name, p.meta)" class="ph"><Icon name="video" :size="32" /></span>
          <Thumb v-else :url="urlOf(p)" :alt="p.name" />
          <span v-if="isVideo(p.name, p.meta)" class="clip"><Icon name="video" :size="14" /> {{ clock(p.meta?.duration) }}</span>
          <span class="tick" :class="{ on: selected.has(p.content_hash) }" title="Select" @click.stop="toggle(p)"><Icon name="check" :size="14" /></span>
        </button>
      </div>
    </template>

    <div v-if="loaded && !list.length" class="card empty">
      <h3>{{ album ? 'This album is empty' : 'No pictures here' }}</h3>
      <div>{{ album ? 'Select pictures in the library and add them here.' : space ? 'Put pictures (JPEG, PNG, WebP, GIF, HEIC…) or videos in this space (any folder) and they appear here.' : 'Create a space in Files first.' }}</div>
    </div>
  </template>

  <!-- Choose an album -->
  <div v-if="picking" class="scrim" @mousedown.self="picking = false">
    <div class="dialog" role="dialog" aria-modal="true">
      <h2>Add {{ selected.size }} picture{{ selected.size === 1 ? '' : 's' }} to…</h2>
      <div class="choices">
        <button v-for="a in albums" :key="a.id" class="choice" @click="addToAlbum(a)">
          <span class="mini"><img v-if="coverOf(a)?.thumbnail" :src="thumbOf(coverOf(a).content_hash)" alt=""></span>
          <span class="grow">{{ a.name }}</span><span class="muted">{{ count(a) }}</span>
        </button>
        <button class="choice" @click="addToAlbum(null)"><span class="mini plus"><Icon name="plus" :size="18" /></span><span class="grow">New album…</span></button>
      </div>
      <div class="row end"><button class="btn" @click="picking = false">Cancel</button></div>
    </div>
  </div>

  <div v-if="current" class="lightbox" @mousedown.self="close">
    <div class="top">
      <span class="title">{{ current.name }}</span>
      <span class="muted">{{ shown + 1 }} / {{ list.length }}</span>
      <button v-if="album && writable" class="iconbtn" title="Use as the cover" @click="makeCover(current)"><Icon name="image" :size="20" /></button>
      <button v-if="motion" class="iconbtn" :class="{ on: playing }" title="Play the motion" @click="playing = !playing"><Icon name="play" :size="20" /></button>
      <button class="iconbtn" :class="{ on: info }" title="Details" @click="info = !info"><Icon name="info" :size="20" /></button>
      <a class="iconbtn" :href="urlOf(current)" title="Download" download @click.prevent="download(urlOf(current))"><Icon name="download" :size="20" /></a>
      <button class="iconbtn" title="Close (Esc)" @click="close"><Icon name="x" :size="22" /></button>
    </div>
    <div class="lbody">
      <div class="stage" @mousedown.self="close">
        <button v-if="shown > 0" class="iconbtn nav prev" title="Previous" @click="show(shown - 1)"><Icon name="arrow-left" :size="26" /></button>
        <video v-if="isVideo(current.name, current.meta)" :key="current.content_hash" :src="streamOf(current)" controls autoplay playsinline></video>
        <video v-else-if="playing && motion" :key="current.content_hash + 'm'" :src="streamOf(current, motion)" controls autoplay loop playsinline @click.stop></video>
        <img v-else-if="full" :src="full" :alt="current.name">
        <span v-else class="spin">Loading…</span>
        <button v-if="shown < list.length - 1" class="iconbtn nav next" title="Next" @click="show(shown + 1)"><Icon name="arrow-right" :size="26" /></button>
      </div>
      <aside v-if="info" class="facts">
        <h3>{{ current.name }}</h3>
        <dl><template v-for="[k, v] in facts" :key="k"><dt>{{ k }}</dt><dd>{{ v }}</dd></template></dl>
      </aside>
    </div>
  </div>
</template>
