<script setup>
import { computed, onMounted, ref } from 'vue';
import { act, api } from '../api.js';
import { ask, toast } from '../store.js';
import { short, when } from '../format.js';
import Icon from '../components/Icon.vue';
import ShareCard from '../components/ShareCard.vue';
import Secret from '../components/Secret.vue';

const view = ref(null);
const me = ref(null);
const grantText = ref('');
const grantName = ref('');

async function accept() {
  const r = await act(() => api('POST', '/api/shares/accept', { grant: grantText.value, name: grantName.value }), 'Space received');
  if (r) { grantText.value = ''; grantName.value = ''; await load(); }
}

async function pull(s) {
  toast('Downloading a full copy…');
  const r = await act(() => api('POST', '/api/shares/pull', { name: s.name }));
  if (r) toast(`Copy done: ${r.chunks_fetched} new block(s), ${r.already_local} already here`);
}
const checking = ref(false);

const load = async () => { view.value = await act(() => api('GET', '/api/shares')); };
const owned = computed(() => view.value.spaces.filter((s) => s.owned));
const received = computed(() => view.value.spaces.filter((s) => !s.owned));

async function forget(s) {
  if (!await ask(`Remove “${s.name}” from your spaces?`, 'The owner keeps their data; you lose access until they share it with you again.', 'Remove', true)) return;
  if (await act(() => api('POST', '/api/shares/forget', { name: s.name }), 'Space removed')) await load();
}

async function sync() {
  if (await act(() => api('POST', '/api/sync'), 'Synchronized')) await load();
}

async function audit() {
  checking.value = true;
  toast('Checking the hosts…');
  try {
    if (await act(() => api('POST', '/api/audit'), 'Check done')) await load();
  } finally {
    checking.value = false;
  }
}

function hostState(a) {
  if (a.error) return { cls: 'bad', text: a.error };
  const failing = a.missing + a.corrupt;
  if (a.repaired) return { cls: failing === a.repaired ? 'ok' : 'bad', text: 'repaired' };
  return failing === 0 ? { cls: 'ok', text: 'healthy' } : { cls: 'bad', text: 'failing' };
}

onMounted(async () => { await load(); me.value = await act(() => api('GET', '/api/identity')); });
</script>

<template>
  <template v-if="view">
    <div class="page-head">
      <div>
        <h1>Shares</h1>
        <div class="sub">Who can read your spaces, and where copies are kept.</div>
      </div>
    </div>

    <div class="card">
      <div class="row spread">
        <div>
          <h2>Replication</h2>
          <div class="muted">
            {{ view.audited_at ? 'Last check: ' + when(view.audited_at) : 'No check yet.' }}
            Each space should be held by {{ view.replication_wanted }} reliable host(s).
          </div>
        </div>
        <div class="row">
          <button class="btn" @click="sync"><Icon name="share" :size="16" /> Synchronize</button>
          <button class="btn primary" :disabled="checking" @click="audit">Check replication now</button>
        </div>
      </div>
      <table v-if="view.audit?.hosts.length">
        <thead><tr><th>Host</th><th>Space</th><th class="num">Checked</th><th class="num">Missing</th><th>State</th></tr></thead>
        <tbody>
          <tr v-for="a in view.audit.hosts" :key="a.host + a.space">
            <td class="mono">{{ short(a.host) }}</td>
            <td>{{ a.space }}</td>
            <td class="num">{{ a.challenged }}</td>
            <td class="num">{{ a.missing + a.corrupt }}</td>
            <td><span class="badge" :class="hostState(a).cls">{{ hostState(a).text }}</span></td>
          </tr>
        </tbody>
      </table>
    </div>

    <div v-if="!owned.length" class="card empty"><h3>Nothing to share yet</h3><div>Create a space in Files first.</div></div>
    <ShareCard v-for="s in owned" :key="s.name" :space="s" :accounts="view.accounts" @changed="load" />

    <div class="card">
      <h2>Receive a space</h2>
      <p class="muted">
        Give your identity to whoever wants to share a space with you; they send back a grant, which you paste here.
      </p>
      <Secret v-if="me" title="Your identity (amana-member:…)" :value="me.member_token" />
      <textarea v-model="grantText" placeholder="amana-grant:… (the grant received)"></textarea>
      <div class="row">
        <input v-model="grantName" class="grow" type="text" placeholder="local name (optional)">
        <button class="btn primary" type="button" :disabled="!grantText.trim()" @click="accept">Accept the space</button>
      </div>
    </div>

    <div v-if="received.length" class="card">
      <h2>Shared with you</h2>
      <table>
        <tbody>
          <tr v-for="s in received" :key="s.name">
            <td><span class="fname"><span class="glyph"><Icon name="lock" :size="18" /></span><span class="name">{{ s.name }}</span></span></td>
            <td class="mono muted">{{ short(s.id) }}</td>
            <td class="num"><span class="badge">read-only · epoch {{ s.epoch }}</span></td>
            <td class="num">
              <button class="btn" type="button" title="Download a full local copy" @click="pull(s)">Download a copy</button>
              <button class="btn danger" type="button" @click="forget(s)">Remove</button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </template>
</template>
