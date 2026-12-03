<script setup>
import { computed, onMounted, ref } from 'vue';
import { act, api } from '../api.js';
import { ago, short, size, when } from '../format.js';
import Icon from '../components/Icon.vue';

const o = ref(null);
onMounted(async () => { o.value = await act(() => api('GET', '/api/overview')); });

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
        </div>
      </div>
      <p v-else-if="o.net" class="muted">No peer yet. Share a space or join a community to see other nodes here.</p>
    </div>

    <div v-for="c in o.communities" :key="c.id" class="card">
      <div class="row spread">
        <h2>Community {{ c.name }}</h2>
        <span class="badge">you are {{ c.my_role }}</span>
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
        </div>
      </div>
    </div>
    <div v-if="!o.communities.length" class="card empty">
      <h3>No community yet</h3>
      <div>A community lets several people host each other's encrypted data.</div>
    </div>
  </template>
</template>
