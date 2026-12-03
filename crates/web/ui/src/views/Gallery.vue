<script setup>
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { act, api, query } from '../api.js';
import { size } from '../format.js';
import Icon from '../components/Icon.vue';
import Thumb from '../components/Thumb.vue';

const spaces = ref([]);
const space = ref(null);
const photos = ref([]);
const loaded = ref(false);
const shown = ref(-1);
const full = ref('');
const info = ref(false);
let fullToken = 0;
let token = 0;
let timer;

const urlOf = (p) => '/api/files/download?' + query({ space: space.value, path: p.path });
const thumbOf = (p) => '/api/photos/thumbnail?' + query({ space: space.value, hash: p.content_hash });
// When it was taken: the camera's date, else the file's.
const dateOf = (p) => (p.meta?.taken ? new Date(p.meta.taken) : new Date((p.modified || 0) * 1000));

// The thumbnails are made by the daemon as pictures arrive: ask again while some are missing.
async function load(quiet = false) {
  const mine = ++token;
  clearTimeout(timer);
  if (!quiet) { photos.value = []; loaded.value = false; }
  if (!space.value) { loaded.value = true; return; }
  const list = await act(() => api('GET', '/api/photos?' + query({ space: space.value })));
  if (mine !== token) return;
  photos.value = (list ?? []).sort((a, b) => dateOf(b) - dateOf(a));
  loaded.value = true;
  if (photos.value.some((p) => !p.thumbnail) && ++attempts < 20) timer = setTimeout(() => load(true), 4000);
}
let attempts = 0;

async function loadSpaces() {
  const list = await act(() => api('GET', '/api/spaces'));
  if (!list) return;
  spaces.value = list;
  space.value = list[0]?.name ?? null;
  await load();
}

function openSpace(name) { space.value = name; attempts = 0; close(); load(); }

const groups = computed(() => {
  const by = new Map();
  photos.value.forEach((p, index) => {
    const d = dateOf(p);
    const key = d.getFullYear() * 100 + d.getMonth();
    if (!by.has(key)) by.set(key, { key, label: d.toLocaleDateString(undefined, { month: 'long', year: 'numeric' }), items: [] });
    by.get(key).items.push({ ...p, index });
  });
  return [...by.values()];
});

const current = computed(() => photos.value[shown.value]);
const facts = computed(() => {
  const p = current.value;
  if (!p) return [];
  const m = p.meta ?? {};
  const rows = [
    ['Taken', m.taken ? dateOf(p).toLocaleString() : null],
    ['Camera', m.camera], ['Lens', m.lens],
    ['Exposure', [m.exposure, m.aperture, m.focal_length, m.iso ? 'ISO ' + m.iso : null].filter(Boolean).join(' · ') || null],
    ['Size', m.width ? `${m.width} × ${m.height} · ${size(p.size)}` : size(p.size)],
    ['Place', m.gps ? `${m.gps[0].toFixed(5)}, ${m.gps[1].toFixed(5)}` : null],
    ['File', p.path],
  ];
  return rows.filter(([, v]) => v);
});

async function show(i) {
  if (i < 0 || i >= photos.value.length) return;
  shown.value = i;
  const token = ++fullToken;
  if (full.value) URL.revokeObjectURL(full.value);
  full.value = '';
  try {
    const res = await fetch(urlOf(photos.value[i]), { credentials: 'same-origin' });
    if (!res.ok) throw new Error(res.statusText);
    const url = URL.createObjectURL(await res.blob());
    if (token === fullToken && shown.value === i) full.value = url;
    else URL.revokeObjectURL(url);
  } catch { /* the stage stays empty: the download link still works */ }
}

function close() {
  shown.value = -1;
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

onMounted(() => { loadSpaces(); window.addEventListener('keydown', key); });
onBeforeUnmount(() => { token++; clearTimeout(timer); window.removeEventListener('keydown', key); close(); });
</script>

<template>
  <div class="page-head">
    <div>
      <h1>Photos</h1>
      <div class="sub">{{ photos.length }} picture{{ photos.length === 1 ? '' : 's' }}{{ space ? ' in ' + space : '' }}</div>
    </div>
  </div>

  <div class="chips">
    <button v-for="s in spaces" :key="s.name" class="chip" :class="{ on: s.name === space }" @click="openSpace(s.name)">
      <Icon :name="s.owned ? 'folder' : 'lock'" :size="16" /> {{ s.name }}
    </button>
  </div>

  <template v-for="g in groups" :key="g.key">
    <div class="month">{{ g.label }} <small>{{ g.items.length }}</small></div>
    <div class="photos">
      <button v-for="p in g.items" :key="p.path" class="photo" :title="p.name" @click="show(p.index)">
        <img v-if="p.thumbnail" :src="thumbOf(p)" :alt="p.name" loading="lazy">
        <Thumb v-else :url="urlOf(p)" :alt="p.name" />
      </button>
    </div>
  </template>

  <div v-if="loaded && !photos.length" class="card empty">
    <h3>No pictures here</h3>
    <div>{{ space ? 'Put JPEG, PNG, WebP or GIF files in this space (any folder) and they appear here.' : 'Create a space in Files first.' }}</div>
  </div>

  <div v-if="current" class="lightbox" @mousedown.self="close">
    <div class="top">
      <span class="title">{{ current.name }}</span>
      <span class="muted">{{ shown + 1 }} / {{ photos.length }}</span>
      <button class="iconbtn" :class="{ on: info }" title="Details" @click="info = !info"><Icon name="info" :size="20" /></button>
      <a class="iconbtn" :href="urlOf(current)" title="Download" download><Icon name="download" :size="20" /></a>
      <button class="iconbtn" title="Close (Esc)" @click="close"><Icon name="x" :size="22" /></button>
    </div>
    <div class="lbody">
    <div class="stage" @mousedown.self="close">
      <button v-if="shown > 0" class="iconbtn nav prev" title="Previous" @click="show(shown - 1)"><Icon name="arrow-left" :size="26" /></button>
      <img v-if="full" :src="full" :alt="current.name">
      <span v-else class="spin">Loading…</span>
      <button v-if="shown < photos.length - 1" class="iconbtn nav next" title="Next" @click="show(shown + 1)"><Icon name="arrow-right" :size="26" /></button>
    </div>
    <aside v-if="info" class="facts">
      <h3>{{ current.name }}</h3>
      <dl><template v-for="[k, v] in facts" :key="k"><dt>{{ k }}</dt><dd>{{ v }}</dd></template></dl>
    </aside>
    </div>
  </div>
</template>
