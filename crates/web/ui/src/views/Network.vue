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
            <button class="btn danger" type="button" @click="removeMember(c, m)">Remove</button>
          </div>
        </div>
      </div>
    </div>
    <div v-if="update" class="card">
      <h2>{{ update.title || 'Update for the other members of' }} {{ update.community }}</h2>
      <p class="muted">{{ update.note }}</p>
      <Secret :title="update.title ? 'Invitation (valid one day)' : 'Roster update'" :value="update.token" />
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
