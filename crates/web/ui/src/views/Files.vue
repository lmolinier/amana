<script setup>
import { computed, onBeforeUnmount, onMounted, reactive, ref } from 'vue';
import { act, api, download, query, upload as putFile, uploadMany } from '../api.js';
import { ago, joinPath, kindOf, size, when } from '../format.js';
import { ask, askText, toast } from '../store.js';
import Icon from '../components/Icon.vue';

// Folders the applications keep in each space (thumbnails, albums): not shown as files.
const HIDDEN = ['.thumbnails', '.sheets', '.index', '.albums'];
// Files up to this size are sent together, a few at a time, in one version of the space; bigger ones alone.
const BIG_FILE = 100 * 1024 * 1024;
const BATCH_FILES = 50;
const BATCH_BYTES = 64 * 1024 * 1024;
const spaces = ref([]);
const space = ref(null);
const path = ref('');
const entries = ref([]);
const loaded = ref(false);
const fileInput = ref(null);
const filter = ref('');
const sort = reactive({ key: 'name', dir: 1 });
const selected = ref(new Set());
const transfers = ref([]);
const dragDepth = ref(0);
const detail = ref(null);

const current = computed(() => spaces.value.find((s) => s.name === space.value));
const writable = computed(() => current.value?.owned);
const dragging = computed(() => dragDepth.value > 0 && writable.value);
const crumbs = computed(() => {
  let acc = '';
  return path.value.split('/').filter(Boolean).map((part) => ({ part, path: (acc = joinPath(acc, part)) }));
});

const sorted = computed(() => {
  const needle = filter.value.trim().toLowerCase();
  const key = sort.key;
  return entries.value
    .filter((e) => !needle || e.name.toLowerCase().includes(needle))
    .sort((a, b) => {
      if (a.kind !== b.kind) return a.kind === 'dir' ? -1 : 1;
      const x = key === 'name' ? a.name.toLowerCase() : a[key] ?? 0;
      const y = key === 'name' ? b.name.toLowerCase() : b[key] ?? 0;
      return (x < y ? -1 : x > y ? 1 : 0) * sort.dir;
    });
});
const summary = computed(() => {
  const files = entries.value.filter((e) => e.kind === 'file');
  const total = files.reduce((n, f) => n + (f.size || 0), 0);
  return `${entries.value.length} item${entries.value.length === 1 ? '' : 's'}` + (files.length ? ` · ${size(total)}` : '');
});
const allSelected = computed(() => sorted.value.length > 0 && sorted.value.every((e) => selected.value.has(e.name)));

function sortBy(key) {
  if (sort.key === key) sort.dir = -sort.dir;
  else { sort.key = key; sort.dir = key === 'name' ? 1 : -1; }
}

function toggle(name) {
  const next = new Set(selected.value);
  next.has(name) ? next.delete(name) : next.add(name);
  selected.value = next;
}
const toggleAll = () => { selected.value = allSelected.value ? new Set() : new Set(sorted.value.map((e) => e.name)); };

async function loadSpaces() {
  const list = await act(() => api('GET', '/api/spaces'));
  if (!list) return;
  spaces.value = list;
  if (!list.some((s) => s.name === space.value)) space.value = list[0]?.name ?? null;
  await load();
}

async function load() {
  selected.value = new Set();
  detail.value = null;
  if (!space.value) { entries.value = []; loaded.value = true; return; }
  const list = await act(() => api('GET', '/api/files?' + query({ space: space.value, path: path.value })));
  if (list) entries.value = path.value ? list : list.filter((e) => !HIDDEN.includes(e.name));
  loaded.value = true;
}

function openSpace(name) { space.value = name; path.value = ''; filter.value = ''; entries.value = []; load(); }
function open(p) { path.value = p; filter.value = ''; load(); }
const full = (name) => joinPath(path.value, name);
const downloadUrl = (name) => '/api/files/download?' + query({ space: space.value, path: full(name) });

async function createSpace() {
  const name = await askText('New space', '', 'Create', 'e.g. photos');
  if (!name?.trim()) return;
  const created = await act(() => api('POST', '/api/spaces', { name: name.trim() }), 'Space created');
  if (created) { space.value = created.name; path.value = ''; await loadSpaces(); }
}

async function deleteSpace() {
  const name = space.value;
  const typed = await askText(`Delete the space “${name}” and ALL its files?`, '', 'Delete', `type ${name} to confirm`);
  if (typed == null) return;
  const r = await act(() => api('POST', '/api/spaces/delete', { name, confirm: typed.trim() }));
  if (!r) return;
  const failed = r.hosts.filter((h) => h.error).length;
  toast(failed ? `Space deleted here; ${failed} host(s) could not be cleaned (run the garbage collection with hosts later)` : 'Space deleted, here and at the hosts');
  space.value = null; path.value = '';
  await loadSpaces();
}

// The files, in groups: small ones together (a version for the group, not for each file), big ones alone.
function batches(files) {
  const out = [];
  let group = [];
  let bytes = 0;
  const flush = () => { if (group.length) out.push(group); group = []; bytes = 0; };
  for (const file of files) {
    if (file.size >= BIG_FILE) { flush(); out.push([file]); continue; }
    group.push(file); bytes += file.size;
    if (group.length >= BATCH_FILES || bytes >= BATCH_BYTES) flush();
  }
  flush();
  return out;
}

async function upload(fileList) {
  const files = [...fileList];
  if (!files.length) return;
  const where = { space: space.value, dir: path.value };
  const pathOf = (file) => joinPath(where.dir, file.name);
  for (const group of batches(files)) {
    const rows = group.map((file) => reactive({ name: file.name, progress: 0, state: 'sending', error: '' }));
    transfers.value.push(...rows);
    const done = (t) => { t.progress = 1; t.state = 'done'; };
    const failed = (t, file, e) => { t.state = 'failed'; t.error = e.message; toast(`${file.name}: ${e.message}`, true); };
    let sent = false;
    if (group.length > 1) {
      try {
        await uploadMany(where.space, group.map((file) => ({ path: pathOf(file), file })), (f) => rows.forEach((t) => { t.progress = f; }));
        rows.forEach(done);
        sent = true;
      } catch { /* all or nothing: nothing was published, the files go one by one */ }
    }
    if (sent) continue;
    for (const [i, file] of group.entries()) {
      const t = rows[i];
      t.progress = 0;
      try {
        await putFile('/api/files/upload?' + query({ space: where.space, path: pathOf(file) }), file, (f) => { t.progress = f; });
        done(t);
      } catch (e) { failed(t, file, e); }
    }
  }
  if (space.value === where.space && path.value === where.dir) await load();
  setTimeout(() => { transfers.value = transfers.value.filter((t) => t.state === 'sending'); }, 4000);
}

function onDrop(e) {
  dragDepth.value = 0;
  if (writable.value && e.dataTransfer?.files.length) upload(e.dataTransfer.files);
}
const onEnter = (e) => { if (e.dataTransfer?.types.includes('Files')) dragDepth.value++; };
const onLeave = () => { dragDepth.value = Math.max(0, dragDepth.value - 1); };
const stop = (e) => e.preventDefault();

async function mkdir() {
  const name = await askText('New folder', '', 'Create', 'Folder name');
  if (name?.trim() && await act(() => api('POST', '/api/files/mkdir', { space: space.value, path: full(name.trim()) }))) await load();
}

async function move(name) {
  const from = full(name);
  const to = await askText('Rename or move', from, 'Save', 'New path');
  if (to && to !== from && await act(() => api('POST', '/api/files/mv', { space: space.value, from, to }))) await load();
}

async function remove(names) {
  const what = names.length === 1 ? `“${names[0]}”` : `${names.length} items`;
  if (!await ask('Delete ' + what + '?', 'This removes them from the space for everyone who can read it.', 'Delete', true)) return;
  for (const name of names) {
    await act(() => api('DELETE', '/api/files?' + query({ space: space.value, path: full(name) })));
  }
  await load();
}

onMounted(() => {
  loadSpaces();
  window.addEventListener('dragenter', onEnter);
  window.addEventListener('dragleave', onLeave);
  window.addEventListener('dragover', stop);
  window.addEventListener('drop', stop);
});
onBeforeUnmount(() => {
  window.removeEventListener('dragenter', onEnter);
  window.removeEventListener('dragleave', onLeave);
  window.removeEventListener('dragover', stop);
  window.removeEventListener('drop', stop);
});
</script>

<template>
  <div @drop.prevent="onDrop">
    <div class="page-head">
      <div>
        <h1>{{ current ? current.name : 'Files' }}</h1>
        <div v-if="current" class="sub">{{ summary }}{{ writable ? '' : ' · shared with you, read-only' }}</div>
      </div>
    </div>

    <div class="chips">
      <button v-for="s in spaces" :key="s.name" class="chip" :class="{ on: s.name === space }" @click="openSpace(s.name)">
        <Icon :name="s.owned ? 'folder' : 'lock'" :size="16" /> {{ s.name }}
      </button>
      <button class="chip add" @click="createSpace"><Icon name="plus" :size="16" /> New space</button>
    </div>

    <div v-if="current" :class="{ 'with-detail': detail }"><div class="card flush">
      <div class="toolbar">
        <div class="crumbs">
          <button :class="{ last: !crumbs.length }" @click="open('')">{{ space }}</button>
          <template v-for="(c, i) in crumbs" :key="c.path">
            <Icon name="chevron" :size="14" class="sep" />
            <button :class="{ last: i === crumbs.length - 1 }" @click="open(c.path)">{{ c.part }}</button>
          </template>
        </div>
        <div class="search">
          <Icon name="search" :size="16" />
          <input v-model="filter" type="text" placeholder="Filter this folder">
        </div>
        <template v-if="writable">
          <button class="btn danger" @click="deleteSpace"><Icon name="trash" :size="18" /> Delete space</button>
          <button class="btn" @click="mkdir"><Icon name="folder-plus" :size="18" /> New folder</button>
          <button class="btn primary" @click="fileInput.click()"><Icon name="upload" :size="18" /> Upload</button>
          <input ref="fileInput" type="file" multiple style="display:none" @change="upload($event.target.files); $event.target.value = ''">
        </template>
      </div>

      <div v-if="selected.size" class="bulk">
        <span>{{ selected.size }} selected</span>
        <span class="grow"></span>
        <button v-if="writable" class="btn danger" @click="remove([...selected])"><Icon name="trash" :size="16" /> Delete</button>
        <button class="btn" @click="selected = new Set()">Clear</button>
      </div>

      <table v-if="sorted.length" class="filelist">
        <thead>
          <tr>
            <th class="check"><input type="checkbox" :checked="allSelected" aria-label="Select all" @change="toggleAll"></th>
            <th class="sortable" @click="sortBy('name')">Name <Icon v-if="sort.key === 'name'" :name="sort.dir > 0 ? 'sort-asc' : 'sort-desc'" :size="14" /></th>
            <th class="sortable num" @click="sortBy('size')">Size <Icon v-if="sort.key === 'size'" :name="sort.dir > 0 ? 'sort-asc' : 'sort-desc'" :size="14" /></th>
            <th class="sortable num" @click="sortBy('modified')">Modified <Icon v-if="sort.key === 'modified'" :name="sort.dir > 0 ? 'sort-asc' : 'sort-desc'" :size="14" /></th>
            <th class="actions"></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="e in sorted" :key="e.name" :class="{ sel: selected.has(e.name), open: detail?.name === e.name }">
            <td class="check"><input type="checkbox" :checked="selected.has(e.name)" :aria-label="'Select ' + e.name" @change="toggle(e.name)"></td>
            <td>
              <div class="fname">
                <span class="glyph" :class="e.kind === 'dir' ? 'dir' : kindOf(e.name)">
                  <Icon :name="e.kind === 'dir' ? 'folder' : kindOf(e.name)" :size="20" />
                </span>
                <button v-if="e.kind === 'dir'" class="name" @click="open(full(e.name))">{{ e.name }}</button>
                <button v-else class="name" @click="detail = detail?.name === e.name ? null : e">{{ e.name }}</button>
              </div>
            </td>
            <td class="num muted">{{ e.kind === 'file' ? size(e.size) : '—' }}</td>
            <td class="num muted">{{ ago(e.modified) }}</td>
            <td class="actions">
              <a v-if="e.kind === 'file'" class="iconbtn" :href="downloadUrl(e.name)" title="Download" download @click.prevent="download(downloadUrl(e.name))"><Icon name="download" :size="18" /></a>
              <template v-if="writable">
                <button class="iconbtn" title="Rename or move" @click="move(e.name)"><Icon name="edit" :size="18" /></button>
                <button class="iconbtn danger" title="Delete" @click="remove([e.name])"><Icon name="trash" :size="18" /></button>
              </template>
            </td>
          </tr>
        </tbody>
      </table>

      <div v-else-if="loaded" class="empty">
        <svg class="art" width="96" height="96" viewBox="0 0 96 96" fill="none" aria-hidden="true">
          <circle cx="48" cy="48" r="44" fill="var(--saffron-soft)" />
          <path d="M22 38a5 5 0 0 1 5-5h12l5 6h25a5 5 0 0 1 5 5v22a5 5 0 0 1-5 5H27a5 5 0 0 1-5-5z" fill="var(--saffron)" />
          <path d="M22 46h52v19a5 5 0 0 1-5 5H27a5 5 0 0 1-5-5z" fill="var(--accent)" opacity=".9" />
        </svg>
        <template v-if="filter">
          <h3>Nothing matches “{{ filter }}”</h3>
          <div>Try another name.</div>
        </template>
        <template v-else>
          <h3>{{ path ? 'This folder is empty' : 'Nothing here yet' }}</h3>
          <div>{{ writable ? 'Drop files anywhere on this page, or use the buttons.' : 'The owner has not put anything here.' }}</div>
          <div v-if="writable" class="row">
            <button class="btn primary" @click="fileInput.click()"><Icon name="upload" :size="18" /> Upload files</button>
            <button class="btn" @click="mkdir"><Icon name="folder-plus" :size="18" /> New folder</button>
          </div>
        </template>
      </div>
    </div>

    <aside v-if="detail" class="detail">
      <button class="iconbtn close" title="Close" @click="detail = null"><Icon name="x" :size="18" /></button>
      <span class="glyph" :class="kindOf(detail.name)"><Icon :name="kindOf(detail.name)" :size="34" /></span>
      <h3>{{ detail.name }}</h3>
      <dl>
        <dt>Size</dt><dd>{{ size(detail.size) }}</dd>
        <dt>Modified</dt><dd>{{ when(detail.modified) }}</dd>
        <dt>Type</dt><dd>{{ kindOf(detail.name) }}</dd>
        <dt>Space</dt><dd>{{ space }}</dd>
        <dt>Folder</dt><dd>{{ path || '/' }}</dd>
      </dl>
      <div class="row">
        <a class="btn primary" :href="downloadUrl(detail.name)" download @click.prevent="download(downloadUrl(detail.name))"><Icon name="download" :size="18" /> Download</a>
        <template v-if="writable">
          <button class="btn" @click="move(detail.name)"><Icon name="edit" :size="16" /> Rename</button>
          <button class="btn danger" @click="remove([detail.name])"><Icon name="trash" :size="16" /></button>
        </template>
      </div>
    </aside>
    </div>

    <div v-else-if="loaded" class="card empty">
      <h3>No space yet</h3>
      <div>A space is a folder that is stored encrypted and replicated. Create your first one.</div>
      <div class="row"><button class="btn primary" @click="createSpace"><Icon name="plus" :size="18" /> New space</button></div>
    </div>

    <div v-if="dragging" class="dropzone"><div><Icon name="upload" :size="48" />Drop to upload to {{ path || space }}</div></div>

    <div v-if="transfers.length" class="transfers">
      <h4>Transfers</h4>
      <div v-for="(t, i) in transfers" :key="i" class="transfer" :class="t.state">
        <div class="row spread"><span class="tname">{{ t.name }}</span>
          <span class="muted">{{ t.state === 'failed' ? 'failed' : t.state === 'done' ? 'done' : Math.round(t.progress * 100) + '%' }}</span></div>
        <div class="bar"><div :style="{ width: t.progress * 100 + '%' }"></div></div>
      </div>
    </div>
  </div>
</template>
