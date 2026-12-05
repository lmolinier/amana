<script setup>
import { computed, onMounted, ref } from 'vue';
import { act, api } from '../api.js';
import { ago, short, size, when } from '../format.js';
import { ask } from '../store.js';
import Icon from '../components/Icon.vue';
import Secret from '../components/Secret.vue';

const o = ref(null);
const load = async () => { o.value = await act(() => api('GET', '/api/overview')); };
onMounted(load);

// The update to hand to the other members after removing one of them.
const update = ref(null);

async function removePeer(p) {
  if (!await ask(`Remove the peer ${p.label || short(p.device)}?`, 'This node stops talking to it until it is added again.', 'Remove', true)) return;
  if (await act(() => api('POST', '/api/peers/remove', { device: p.device }), 'Peer removed')) await load();
}

// Adding a peer: the ticket of another node, or a member identifier.
const peerTarget = ref('');
async function addPeer() {
  if (await act(() => api('POST', '/api/peers', { target: peerTarget.value }), 'Peer added')) { peerTarget.value = ''; await load(); }
}

// Joining a community: invitation -> request (to the administrator) -> welcome (from them).
const invitationText = ref('');
const joining = ref(null);
const welcomeText = ref('');
async function join() {
  joining.value = await act(() => api('POST', '/api/communities/join', { invitation: invitationText.value }));
  if (joining.value) invitationText.value = '';
}
async function acceptWelcome() {
  if (await act(() => api('POST', '/api/communities/accept', { welcome: welcomeText.value }), 'Community joined')) {
    welcomeText.value = ''; joining.value = null; await load();
  }
}

// Admitting someone (administrators): they announce their fingerprint through another channel.
const admitting = ref({}); // community name -> { request, fingerprint, seen }
const adm = (c) => (admitting.value[c.name] ??= { request: '', fingerprint: '', seen: null });
async function inspect(c) {
  const a = adm(c);
  const r = await act(() => api('POST', '/api/communities/inspect', { request: a.request }));
  if (r) a.seen = r.fingerprint;
}
async function admit(c) {
  const a = adm(c);
  const r = await act(() => api('POST', '/api/communities/admit', { community: c.name, request: a.request, fingerprint: a.fingerprint }));
  if (r) { update.value = { community: c.name, title: 'Welcome for a new member of', hint: 'welcome', ...r }; admitting.value[c.name] = { request: '', fingerprint: '', seen: null }; await load(); }
}

// The roster: synchronizes members that cannot reach each other.
const rosterText = ref({});
async function exportRoster(c) {
  const r = await act(() => api('POST', '/api/communities/export', { community: c.name }));
  if (r) update.value = { community: c.name, title: 'Roster of', hint: 'roster', ...r };
}
async function importRoster(c) {
  const r = await act(() => api('POST', '/api/communities/import', { community: c.name, roster: rosterText.value[c.name] ?? '' }));
  if (r) { toast(`${r.applied} update(s) applied, ${r.rejected} rejected`); rosterText.value[c.name] = ''; await load(); }
}

const newName = ref('');
async function create() {
  if (await act(() => api('POST', '/api/communities', { name: newName.value }), 'Community created')) { newName.value = ''; await load(); }
}

async function invite(c) {
  const r = await act(() => api('POST', '/api/communities/invite', { community: c.name }));
  if (r) update.value = { community: c.name, title: 'Invitation to', ...r };
}

async function leave(c) {
  if (!await ask(`Leave the community ${c.name}?`, 'It disappears from this node. An invitation brings you back.', 'Leave', true)) return;
  if (await act(() => api('POST', '/api/communities/leave', { community: c.name }), 'Community left')) await load();
}

async function promoteMember(c, m) {
  if (!await ask(`Make ${short(m.member_id)} an administrator of ${c.name}?`, 'They can invite, admit and remove members. Only the founder can do this. The other members must import the update shown afterwards.', 'Promote')) return;
  const r = await act(() => api('POST', '/api/communities/members/promote', { community: c.name, member: m.member_id }), 'Member promoted');
  if (r) { update.value = { community: c.name, ...r }; await load(); }
}

async function demoteMember(c, m) {
  if (!await ask(`Make ${short(m.member_id)} an ordinary member of ${c.name}?`, 'They stay in the community but can no longer invite, admit or remove. What they did as an administrator stays valid. Only the founder can do this. The other members must import the update shown afterwards.', 'Demote')) return;
  const r = await act(() => api('POST', '/api/communities/members/demote', { community: c.name, member: m.member_id }), 'Member demoted');
  if (r) { update.value = { community: c.name, ...r }; await load(); }
}

async function removeMember(c, m) {
  if (!await ask(`Remove ${short(m.member_id)} from ${c.name}?`, 'They lose their place in the community. The other members must import the update shown afterwards.', 'Remove', true)) return;
  const r = await act(() => api('POST', '/api/communities/members/remove', { community: c.name, member: m.member_id }), 'Member removed');
  if (r) { update.value = { community: c.name, ...r }; await load(); }
}

const usage = computed(() => o.value.usage);
const percent = computed(() => {
  const s = usage.value.storage;
  return s.quota ? Math.min(100, (100 * s.used) / s.quota) : null;
});
const diskPercent = computed(() => {
  const d = usage.value.disk;
  return d ? Math.min(100, (100 * (d.total - d.free)) / d.total) : null;
});
const peers = computed(() => o.value.net?.peers ?? []);
const online = computed(() => peers.value.filter((p) => p.connected).length);
const pathLabel = (p) => (!p.connected ? 'offline' : p.path || 'connected');
</script>

<template>
  <template v-if="o">
    <div class="page-head">
      <div>
        <h1>Network &amp; community</h1>
        <div class="sub">How this node stores your data and reaches the others.</div>
      </div>
    </div>

    <div class="stats">
      <div class="stat">
        <div class="label">Storage</div>
        <div class="value">{{ size(usage.storage.used) }}</div>
        <div class="bar"><div :style="{ width: (percent ?? 0) + '%' }"></div></div>
        <div class="hint">{{ usage.storage.quota ? 'of ' + size(usage.storage.quota) : 'no quota' }} · {{ o.status.spaces }} space(s)</div>
      </div>
      <div class="stat">
        <div class="label">Hosting for others</div>
        <div class="value">{{ size(usage.hosting.used) }}</div>
        <div class="hint">sent {{ size(usage.sent_bytes) }} · received {{ size(usage.received_bytes) }}</div>
      </div>
      <div v-if="usage.disk" class="stat">
        <div class="label">Disk</div>
        <div class="value">{{ size(usage.disk.free) }} <span class="unit">free</span></div>
        <div class="bar"><div :style="{ width: diskPercent + '%' }"></div></div>
        <div class="hint">of {{ size(usage.disk.total) }}</div>
      </div>
      <div class="stat">
        <div class="label">Peers online</div>
        <div class="value">{{ online }} <span class="unit">/ {{ peers.length }}</span></div>
        <div class="hint">
          <template v-if="o.net_error"><span class="dot bad"></span> network unavailable</template>
          <template v-else-if="o.net?.rendezvous"><span class="dot" :class="o.net.rendezvous.last_error ? 'bad' : 'ok'"></span>
            {{ o.net.rendezvous.last_error || (o.net.rendezvous.last_published ? 'published ' + ago(o.net.rendezvous.last_published) : 'not published yet') }}</template>
          <template v-else>direct links</template>
        </div>
      </div>
    </div>

    <div class="card">
      <div class="row spread"><h2>Peers</h2><span v-if="o.net?.relay" class="badge"><Icon name="network" :size="12" /> relay {{ o.net.relay }}</span></div>
      <p v-if="o.net_error" class="muted">Network unavailable: {{ o.net_error }}</p>
      <div v-if="peers.length" class="tiles">
        <div v-for="p in peers" :key="p.device" class="tile">
          <div class="row">
            <span class="glyph" :class="p.connected ? 'image' : ''"><Icon name="devices" :size="20" /></span>
            <div class="grow">
              <div class="title">{{ p.label || short(p.device) }}</div>
              <div class="mono muted">{{ short(p.member) }}</div>
            </div>
          </div>
          <div class="row spread">
            <span class="status"><span class="dot" :class="p.connected ? 'ok' : 'warn'"></span> {{ pathLabel(p) }}</span>
            <span v-if="p.can_host" class="badge ok">hosts for us</span>
          </div>
          <div class="row end"><button class="btn danger" type="button" @click="removePeer(p)">Remove</button></div>
        </div>
      </div>
      <p v-else-if="o.net" class="muted">No peer yet. Share a space or join a community to see other nodes here.</p>
    </div>

    <form class="card" @submit.prevent="addPeer">
      <h2>Add a peer</h2>
      <p class="muted">Paste the ticket of another node (<code>amana-peer:…</code>) or a member identifier.</p>
      <Secret v-if="o.net?.ticket" title="This node's ticket, to give to others" :value="o.net.ticket" />
      <div class="row">
        <input v-model="peerTarget" class="grow" type="text" placeholder="amana-peer:… or member id">
        <button class="btn primary" type="submit" :disabled="!peerTarget.trim()">Add</button>
      </div>
    </form>

    <div v-for="c in o.communities" :key="c.id" class="card">
      <div class="row spread">
        <h2>Community {{ c.name }}</h2>
        <div class="row">
          <span class="badge">you are {{ c.my_role }}</span>
          <button v-if="c.my_role === 'admin'" class="btn" type="button" @click="invite(c)">Invite</button>
          <button class="btn danger" type="button" @click="leave(c)">Leave</button>
        </div>
      </div>
      <div class="tiles">
        <div v-for="m in c.members" :key="m.member_id" class="tile">
          <div class="row">
            <span class="avatar">{{ (m.role || '?').slice(0, 1) }}</span>
            <div class="grow">
              <div class="title mono">{{ short(m.member_id) }}</div>
              <div class="muted">{{ m.role }}{{ m.is_me ? ' · you' : '' }}</div>
            </div>
          </div>
          <div v-if="c.my_role === 'admin' && !m.is_me" class="row end">
            <button v-if="m.role !== 'admin'" class="btn" type="button" @click="promoteMember(c, m)">Make admin</button>
            <button v-else-if="!m.is_founder" class="btn" type="button" @click="demoteMember(c, m)">Remove admin</button>
            <button class="btn danger" type="button" @click="removeMember(c, m)">Remove</button>
          </div>
        </div>
      </div>
      <div v-if="c.my_role === 'admin'" class="admit">
        <h3>Admit someone</h3>
        <textarea v-model="adm(c).request" placeholder="amana-join:… (the request received)" @input="adm(c).seen = null"></textarea>
        <div class="row">
          <button class="btn" type="button" :disabled="!adm(c).request.trim()" @click="inspect(c)">Show the fingerprint</button>
          <span v-if="adm(c).seen" class="mono">{{ adm(c).seen }}</span>
        </div>
        <p v-if="adm(c).seen" class="muted">Ask the person to read you their fingerprint (voice, message) and type it here: it must be the same.</p>
        <div class="row">
          <input v-model="adm(c).fingerprint" class="grow" type="text" placeholder="fingerprint announced by the person">
          <button class="btn primary" type="button" :disabled="!adm(c).fingerprint.trim()" @click="admit(c)">Admit</button>
        </div>
      </div>
      <div class="row end">
        <button class="btn" type="button" @click="exportRoster(c)">Export the roster</button>
      </div>
      <div class="row">
        <input v-model="rosterText[c.name]" class="grow" type="text" placeholder="amana-roster:… (to import)">
        <button class="btn" type="button" :disabled="!(rosterText[c.name] ?? '').trim()" @click="importRoster(c)">Import</button>
      </div>
    </div>
    <div v-if="update" class="card">
      <h2>{{ update.title || 'Update for the other members of' }} {{ update.community }}</h2>
      <p class="muted">{{ update.note }}</p>
      <Secret :title="{ welcome: 'Welcome (to send back to the person)', roster: 'Roster' }[update.hint] ?? (update.title ? 'Invitation (valid one day)' : 'Roster update')" :value="update.token" />
    </div>
    <div class="card">
      <h2>Join a community</h2>
      <p class="muted">Paste an invitation (<code>amana-invite:…</code>). You get a request to hand to the administrator, and your fingerprint to read to them.</p>
      <textarea v-model="invitationText" placeholder="amana-invite:…"></textarea>
      <p><button class="btn" type="button" :disabled="!invitationText.trim()" @click="join">Create my request</button></p>
      <div v-if="joining">
        <p>Request for <strong>{{ joining.community }}</strong>. Your fingerprint: <span class="mono">{{ joining.fingerprint }}</span></p>
        <Secret title="Request for the administrator" :value="joining.token" />
      </div>
      <textarea v-model="welcomeText" placeholder="amana-welcome:… (the answer of the administrator)"></textarea>
      <p><button class="btn primary" type="button" :disabled="!welcomeText.trim()" @click="acceptWelcome">Finish joining</button></p>
    </div>

    <form class="card" @submit.prevent="create">
      <h2>{{ o.communities.length ? 'Create another community' : 'Create a community' }}</h2>
      <p class="muted">A community lets several people host each other's encrypted data. You are its administrator.</p>
      <div class="row">
        <input v-model="newName" class="grow" type="text" placeholder="community name">
        <button class="btn primary" type="submit"><Icon name="plus" :size="18" /> Create</button>
      </div>
    </form>
  </template>
</template>
