<script setup>
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { act, api, query } from '../api.js';
import { joinPath } from '../format.js';
import Icon from '../components/Icon.vue';
import Thumb from '../components/Thumb.vue';

const IMAGES = new Set(['jpg', 'jpeg', 'png', 'gif', 'webp', 'avif', 'bmp', 'svg']);

const spaces = ref([]);
const space = ref(null);
const photos = ref([]);
const loaded = ref(false);
const scanning = ref(false);
const shown = ref(-1);
const full = ref('');
let scan = 0;
let fullToken = 0;

const isImage = (name) => IMAGES.has(name.split('.').pop().toLowerCase());
const urlOf = (p) => '/api/files/download?' + query({ space: space.value, path: p.path });

// Every picture of the space, folders included, newest first.
async function walk(where, dir, found, token) {
  const list = await api('GET', '/api/files?' + query({ space: where, path: dir }));
  const dirs = [];
  for (const e of list) {
    if (e.kind === 'dir') dirs.push(e.name);
    else if (isImage(e.name)) found.push({ name: e.name, path: joinPath(dir, e.name), modified: e.modified, size: e.size });
  }
  for (const d of dirs) {
    if (token !== scan) return;
    await walk(where, joinPath(dir, d), found, token);
  }
}

async function load() {
  const token = ++scan;
  photos.value = [];
  loaded.value = false;
  if (!space.value) { loaded.value = true; return; }
  scanning.value = true;
  const found = [];
  await act(() => walk(space.value, '', found, token));
  if (token !== scan) return;
  photos.value = found.sort((a, b) => (b.modified ?? 0) - (a.modified ?? 0));
  scanning.value = false;
  loaded.value = true;
}

async function loadSpaces() {
  const list = await act(() => api('GET', '/api/spaces'));
  if (!list) return;
  spaces.value = list;
  space.value = list[0]?.name ?? null;
  await load();
}

function openSpace(name) { space.value = name; load(); }

const groups = computed(() => {
  const by = new Map();
  photos.value.forEach((p, index) => {
    const d = p.modified ? new Date(p.modified * 1000) : null;
    const key = d ? d.getFullYear() * 100 + d.getMonth() : 0;
    if (!by.has(key)) by.set(key, { key, label: d ? d.toLocaleDateString(undefined, { month: 'long', year: 'numeric' }) : 'Undated', items: [] });
    by.get(key).items.push({ ...p, index });
  });
  return [...by.values()];
});

const current = computed(() => photos.value[shown.value]);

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
onBeforeUnmount(() => { scan++; window.removeEventListener('keydown', key); close(); });
</script>

<template>
  <div class="page-head">
    <div>
      <h1>Photos</h1>
      <div class="sub">{{ scanning ? 'Looking for pictures…' : photos.length + ' picture' + (photos.length === 1 ? '' : 's') + (space ? ' in ' + space : '') }}</div>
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
        <Thumb :url="urlOf(p)" :alt="p.name" />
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
      <a class="iconbtn" :href="urlOf(current)" title="Download" download><Icon name="download" :size="20" /></a>
      <button class="iconbtn" title="Close (Esc)" @click="close"><Icon name="x" :size="22" /></button>
    </div>
    <div class="stage" @mousedown.self="close">
      <button v-if="shown > 0" class="iconbtn nav prev" title="Previous" @click="show(shown - 1)"><Icon name="arrow-left" :size="26" /></button>
      <img v-if="full" :src="full" :alt="current.name">
      <span v-else class="spin">Loading…</span>
      <button v-if="shown < photos.length - 1" class="iconbtn nav next" title="Next" @click="show(shown + 1)"><Icon name="arrow-right" :size="26" /></button>
    </div>
  </div>
</template>
