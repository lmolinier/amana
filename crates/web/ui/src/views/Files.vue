<script setup>
import { computed, onMounted, ref } from 'vue';
import { act, api, query } from '../api.js';
import { joinPath, size, when } from '../format.js';

const spaces = ref([]);
const space = ref(null);
const path = ref('');
const entries = ref([]);
const newSpace = ref('');
const fileInput = ref(null);
const dragging = ref(false);

const current = computed(() => spaces.value.find((s) => s.name === space.value));
const writable = computed(() => current.value?.owned);
const crumbs = computed(() => {
  let acc = '';
  return path.value.split('/').filter(Boolean).map((part) => ({ part, path: (acc = joinPath(acc, part)) }));
});
const sorted = computed(() => [...entries.value].sort((a, b) =>
  a.kind === b.kind ? a.name.localeCompare(b.name) : a.kind === 'dir' ? -1 : 1));

async function loadSpaces() {
  const list = await act(() => api('GET', '/api/spaces'));
  if (!list) return;
  spaces.value = list;
  if (!list.some((s) => s.name === space.value)) space.value = list[0]?.name ?? null;
  await load();
}

async function load() {
  entries.value = [];
  if (!space.value) return;
  const list = await act(() => api('GET', '/api/files?' + query({ space: space.value, path: path.value })));
  if (list) entries.value = list;
}

function openSpace(name) { space.value = name; path.value = ''; load(); }
function open(p) { path.value = p; load(); }
const full = (name) => joinPath(path.value, name);
const downloadUrl = (name) => '/api/files/download?' + query({ space: space.value, path: full(name) });

async function createSpace() {
  if (!newSpace.value.trim()) return;
  const created = await act(() => api('POST', '/api/spaces', { name: newSpace.value }), 'Space created');
  if (created) { newSpace.value = ''; space.value = created.name; path.value = ''; await loadSpaces(); }
}

async function upload(files) {
  for (const f of files) {
    await act(() => api('PUT', '/api/files/upload?' + query({ space: space.value, path: full(f.name) }), undefined, f), f.name + ' uploaded');
  }
  await load();
}

function onDrop(e) {
  dragging.value = false;
  if (writable.value) upload(e.dataTransfer.files);
}

async function mkdir() {
  const name = prompt('Folder name');
  if (name && await act(() => api('POST', '/api/files/mkdir', { space: space.value, path: full(name) }))) await load();
}

async function move(name) {
  const from = full(name);
  const to = prompt('New path (rename or move)', from);
  if (to && to !== from && await act(() => api('POST', '/api/files/mv', { space: space.value, from, to }))) await load();
}

async function remove(name) {
  const target = full(name);
  if (confirm('Delete ' + target + '?') && await act(() => api('DELETE', '/api/files?' + query({ space: space.value, path: target })))) await load();
}

onMounted(loadSpaces);
</script>

<template>
  <div class="card">
    <div class="row">
      <div v-if="spaces.length" class="grow">
        <select :value="space" @change="openSpace($event.target.value)">
          <option v-for="s in spaces" :key="s.name" :value="s.name">{{ s.name }}{{ s.owned ? '' : ' (read-only)' }}</option>
        </select>
      </div>
      <span v-else class="grow muted">No space yet.</span>
      <input v-model="newSpace" type="text" placeholder="new space" style="width:160px" @keydown.enter="createSpace">
      <button class="btn" @click="createSpace">Create</button>
    </div>
  </div>

  <div v-if="current" class="card" :class="{ drop: dragging }"
       @dragover.prevent="dragging = writable" @dragleave="dragging = false" @drop.prevent="onDrop">
    <div class="row spread">
      <div class="crumbs">
        <button class="link" @click="open('')">{{ space }}</button>
        <template v-for="c in crumbs" :key="c.path">/<button class="link" @click="open(c.path)">{{ c.part }}</button></template>
      </div>
      <div v-if="writable" class="row">
        <button class="btn primary" @click="fileInput.click()">Upload</button>
        <input ref="fileInput" type="file" multiple style="display:none" @change="upload($event.target.files)">
        <button class="btn" @click="mkdir">New folder</button>
      </div>
      <span v-else class="muted">Shared with you: read-only.</span>
    </div>

    <table>
      <thead><tr><th>Name</th><th class="num">Size</th><th class="num">Modified</th><th></th></tr></thead>
      <tbody>
        <tr v-for="e in sorted" :key="e.name">
          <td>
            <button v-if="e.kind === 'dir'" class="link" @click="open(full(e.name))">📁 {{ e.name }}</button>
            <span v-else>{{ e.name }}</span>
          </td>
          <td class="num">{{ e.kind === 'file' ? size(e.size) : '' }}</td>
          <td class="num muted">{{ when(e.modified) }}</td>
          <td class="num">
            <a v-if="e.kind === 'file'" :href="downloadUrl(e.name)">download</a>
            <template v-if="writable">
              <button class="link" @click="move(e.name)">rename</button>
              <button class="link danger" @click="remove(e.name)">delete</button>
            </template>
          </td>
        </tr>
        <tr v-if="!sorted.length"><td colspan="4" class="muted">Empty.</td></tr>
      </tbody>
    </table>
  </div>
</template>
