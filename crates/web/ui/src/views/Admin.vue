<script setup>
import { onMounted, ref } from 'vue';
import { act, api } from '../api.js';
import { askText, ask } from '../store.js';
import { size, when } from '../format.js';
import Icon from '../components/Icon.vue';
import Secret from '../components/Secret.vue';
import QrCode from '../components/QrCode.vue';

const accounts = ref([]);
const name = ref('');
const invitation = ref(null);

const load = async () => { accounts.value = (await act(() => api('GET', '/api/admin/accounts'))) ?? []; };

async function invite() {
  const r = await act(() => api('POST', '/api/admin/accounts', { name: name.value }));
  if (!r) return;
  const code = r.token.split(':')[1];
  // The link carries the code (and the node's address, for the phone app) in its fragment: it is
  // not sent to the server, nor to a proxy's logs.
  const node = r.token.split(':').slice(2).join(':');
  invitation.value = { ...r, code, link: `${location.origin}/#invite=${code}&node=${encodeURIComponent(node)}` };
  name.value = '';
  await load();
}

// ----- Quotas and deletion -----

const GIB = 1024 ** 3;
const editing = ref(null); // { name, storage, hosting_member, hosting_total } in GiB, '' = no limit
const toGib = (bytes) => (bytes == null ? '' : String(Math.round((bytes / GIB) * 100) / 100));
const toBytes = (text) => {
  const t = String(text ?? '').trim();
  if (t === '') return null;
  const n = Number(t.replace(',', '.'));
  if (!Number.isFinite(n) || n < 0) throw new Error(`“${text}” is not a size in GiB`);
  return Math.round(n * GIB);
};

async function editQuota(a) {
  if (editing.value?.name === a.name) { editing.value = null; return; }
  const p = await act(() => api('GET', '/api/admin/accounts/quota?name=' + encodeURIComponent(a.name)));
  if (p) editing.value = { name: a.name, storage: toGib(p.storage), hosting_member: toGib(p.hosting_member), hosting_total: toGib(p.hosting_total) };
}

async function saveQuota() {
  const e = editing.value;
  const done = await act(async () => api('POST', '/api/admin/accounts/quota', {
    name: e.name, storage: toBytes(e.storage), hosting_member: toBytes(e.hosting_member), hosting_total: toBytes(e.hosting_total),
  }), 'Quotas saved');
  if (done) { editing.value = null; await load(); }
}

async function remove(a) {
  if (a.state === 'pending') {
    if (!await ask(`Cancel the invitation of “${a.name}”?`, 'The code stops working.', 'Cancel the invitation', true)) return;
    if (await act(() => api('POST', '/api/admin/accounts/remove', { name: a.name, confirm: a.name }), 'Invitation cancelled')) await load();
    return;
  }
  const typed = await askText(`Delete “${a.name}” and ALL its data?`, '', 'Delete', `type ${a.name} to confirm`);
  if (typed == null) return;
  if (await act(() => api('POST', '/api/admin/accounts/remove', { name: a.name, confirm: typed.trim() }), 'Account deleted')) await load();
}

onMounted(load);
</script>

<template>
  <div class="page-head">
    <div>
      <h1>Accounts</h1>
      <div class="sub">The people who use this daemon.</div>
    </div>
  </div>

  <div class="tiles">
    <div v-for="a in accounts" :key="a.name" class="tile">
      <div class="row">
        <span class="avatar">{{ a.name.slice(0, 1) }}</span>
        <div class="grow">
          <div class="title">{{ a.name }}</div>
          <div class="muted"><span class="dot" :class="a.state === 'open' ? 'ok' : 'warn'"></span> {{ a.state }}</div>
        </div>
      </div>
      <div class="facts">
        <div><b>{{ a.spaces ?? 0 }}</b> spaces</div>
        <div><b>{{ size(a.stored) }}</b> stored</div>
        <div><b>{{ size(a.hosted) }}</b> hosted</div>
        <div><b>{{ a.clients }}</b> devices</div>
      </div>
      <div v-if="a.storage_quota != null" class="muted">Storage quota {{ size(a.storage_quota) }}</div>
      <div v-if="!a.admin" class="row end">
        <button v-if="a.state !== 'pending'" class="btn" type="button" @click="editQuota(a)">Quotas</button>
        <button class="btn danger" type="button" @click="remove(a)">{{ a.state === 'pending' ? 'Cancel invitation' : 'Delete' }}</button>
      </div>
      <form v-if="editing?.name === a.name" class="quota" @submit.prevent="saveQuota">
        <label>Storage for the account itself (GiB, empty = no limit)</label>
        <input v-model="editing.storage" type="text" inputmode="decimal">
        <label>Offered to each other member (GiB)</label>
        <input v-model="editing.hosting_member" type="text" inputmode="decimal">
        <label>Hosted for others in total (GiB)</label>
        <input v-model="editing.hosting_total" type="text" inputmode="decimal">
        <div class="row end"><button class="btn primary" type="submit">Save</button></div>
      </form>
    </div>
  </div>

  <form class="card" @submit.prevent="invite">
    <h2>Invite a person</h2>
    <p class="muted">
      Reserves an account and gives a single-use invitation: the person scans the QR code with the Amana app
      (or opens the link in a browser), chooses a passphrase and the account is created. It works once.
    </p>
    <div class="row">
      <input v-model="name" class="grow" type="text" placeholder="account name (lowercase letters, digits, dashes)">
      <button class="btn primary" type="submit"><Icon name="plus" :size="18" /> Create the invitation</button>
    </div>
    <div v-if="invitation">
      <p>Account <strong>{{ invitation.name }}</strong> reserved until {{ when(invitation.expires) }}.</p>
      <div class="qr"><QrCode :text="invitation.link" /></div>
      <Secret title="Invitation link" :value="invitation.link" />
      <Secret title="Enrollment code (to type on the sign-up page)" :value="invitation.code" />
      <Secret title="Full token (for the CLI: amana remote enroll)" :value="invitation.token" />
    </div>
  </form>
</template>
