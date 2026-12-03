<script setup>
import { computed, onMounted, ref } from 'vue';
import { act, api } from '../api.js';
import { short, size, when } from '../format.js';

const o = ref(null);
onMounted(async () => { o.value = await act(() => api('GET', '/api/overview')); });

const usage = computed(() => o.value.usage);
const percent = computed(() => {
  const s = usage.value.storage;
  return s.quota ? Math.min(100, (100 * s.used) / s.quota) : null;
});
const peers = computed(() => o.value.net?.peers ?? []);
</script>

<template>
  <template v-if="o">
    <div class="card">
      <h2>Storage</h2>
      <div>
        {{ size(usage.storage.used) }}{{ usage.storage.quota ? ' of ' + size(usage.storage.quota) : ' (no quota)' }}
        · {{ o.status.spaces }} space(s)
      </div>
      <div v-if="percent != null" class="bar"><div :style="{ width: percent + '%' }"></div></div>
      <div class="muted">
        Hosting for others: {{ size(usage.hosting.used) }} · sent {{ size(usage.sent_bytes) }}
        · received {{ size(usage.received_bytes) }}
        <template v-if="usage.disk"> · disk free {{ size(usage.disk.free) }} of {{ size(usage.disk.total) }}</template>
      </div>
    </div>

    <div class="card">
      <h2>Peers</h2>
      <p v-if="o.net_error" class="muted">Network unavailable: {{ o.net_error }}</p>
      <p v-if="o.net?.rendezvous" class="muted">
        Rendezvous {{ o.net.rendezvous.url }}:
        <span v-if="o.net.rendezvous.last_error" class="badge bad">{{ o.net.rendezvous.last_error }}</span>
        <span v-else class="badge ok">{{ o.net.rendezvous.last_published ? 'published ' + when(o.net.rendezvous.last_published) : 'not published yet' }}</span>
      </p>
      <p v-if="o.net?.relay" class="muted">Relay: {{ o.net.relay }}</p>
      <table v-if="peers.length">
        <thead><tr><th>Peer</th><th>Member</th><th>State</th><th>Path</th><th>Hosts for us</th></tr></thead>
        <tbody>
          <tr v-for="p in peers" :key="p.device">
            <td>{{ p.label || short(p.device) }}</td>
            <td class="mono">{{ short(p.member) }}</td>
            <td><span class="badge" :class="p.connected ? 'ok' : 'warn'">{{ p.connected ? 'connected' : 'offline' }}</span></td>
            <td>{{ p.path || '' }}</td>
            <td>{{ p.can_host ? 'yes' : 'no' }}</td>
          </tr>
        </tbody>
      </table>
      <p v-else-if="o.net" class="muted">No peer yet.</p>
    </div>

    <div v-for="c in o.communities" :key="c.id" class="card">
      <div class="row spread">
        <h2>Community {{ c.name }}</h2>
        <span class="badge">you are {{ c.my_role }}</span>
      </div>
      <table>
        <thead><tr><th>Member</th><th>Role</th></tr></thead>
        <tbody>
          <tr v-for="m in c.members" :key="m.member_id">
            <td class="mono">{{ short(m.member_id) }}{{ m.is_me ? '  (you)' : '' }}</td>
            <td>{{ m.role }}</td>
          </tr>
        </tbody>
      </table>
    </div>
    <div v-if="!o.communities.length" class="card muted">This account is not in a community yet.</div>
  </template>
</template>
