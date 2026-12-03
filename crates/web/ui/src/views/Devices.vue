<script setup>
import { onMounted, ref } from 'vue';
import { act, api } from '../api.js';
import { ask, state } from '../store.js';
import { ago, short } from '../format.js';
import Icon from '../components/Icon.vue';

const devices = ref([]);
const loaded = ref(false);
const key = ref('');
const label = ref('');

const load = async () => { devices.value = (await act(() => api('GET', '/api/devices'))) ?? []; loaded.value = true; };

async function register() {
  if (await act(() => api('POST', '/api/devices', { key: key.value, label: label.value }), 'Device registered')) {
    key.value = ''; label.value = '';
    await load();
  }
}

async function revoke(d) {
  if (await ask(`Revoke “${d.label}”?`, 'It loses access to this account at its next request.', 'Revoke', true)
      && await act(() => api('DELETE', '/api/devices/' + short(d.device)), 'Device revoked')) await load();
}

onMounted(load);
</script>

<template>
  <div class="page-head">
    <div>
      <h1>Devices</h1>
      <div class="sub">Each device holds its own key; whoever has an authorized key acts for {{ state.session.account }}.</div>
    </div>
  </div>

  <div class="tiles">
    <div v-for="d in devices" :key="d.device" class="tile">
      <div class="row">
        <span class="glyph"><Icon name="devices" :size="20" /></span>
        <div class="grow">
          <div class="title">{{ d.label }}</div>
          <div class="mono muted">{{ short(d.device) }}…</div>
        </div>
        <button class="iconbtn danger" title="Revoke" @click="revoke(d)"><Icon name="trash" :size="18" /></button>
      </div>
      <div class="muted">Added {{ ago(d.added) }}</div>
    </div>
    <div v-if="loaded && !devices.length" class="tile muted">No device registered yet.</div>
  </div>

  <form class="card" @submit.prevent="register">
    <h2>Register a device</h2>
    <p class="muted">
      On a computer, run <code>amana remote init</code> and copy the key it prints; the Android app
      shows its key on its first screen.
    </p>
    <div class="row">
      <div class="grow"><label>Device key</label>
        <input v-model="key" type="text" placeholder="64 hexadecimal characters" autocomplete="off"></div>
      <div class="grow"><label>Name</label>
        <input v-model="label" type="text" placeholder="e.g. phone, laptop (CLI)"></div>
    </div>
    <div class="row end"><button class="btn primary" type="submit"><Icon name="plus" :size="18" /> Register</button></div>
  </form>
</template>
