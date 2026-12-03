<script setup>
import { onMounted, ref } from 'vue';
import { act, api } from '../api.js';
import { state } from '../store.js';
import { short, when } from '../format.js';

const devices = ref([]);
const key = ref('');
const label = ref('');

const load = async () => { devices.value = (await act(() => api('GET', '/api/devices'))) ?? []; };

async function register() {
  if (await act(() => api('POST', '/api/devices', { key: key.value, label: label.value }), 'Device registered')) {
    key.value = ''; label.value = '';
    await load();
  }
}

async function revoke(d) {
  if (confirm(`Revoke ${d.label}? It loses access at its next request.`)
      && await act(() => api('DELETE', '/api/devices/' + short(d.device)), 'Device revoked')) await load();
}

onMounted(load);
</script>

<template>
  <div class="card">
    <h2>Devices of the account {{ state.session.account }}</h2>
    <p class="muted">
      Each device holds its own key; whoever has an authorized key acts for this account (CLI,
      Android app, Finder extension…).
    </p>
    <table>
      <thead><tr><th>Name</th><th>Key</th><th>Added</th><th></th></tr></thead>
      <tbody>
        <tr v-for="d in devices" :key="d.device">
          <td>{{ d.label }}</td>
          <td class="mono">{{ short(d.device) }}…</td>
          <td class="muted">{{ when(d.added) }}</td>
          <td class="num"><button class="link danger" @click="revoke(d)">revoke</button></td>
        </tr>
        <tr v-if="!devices.length"><td colspan="4" class="muted">No device registered.</td></tr>
      </tbody>
    </table>
  </div>

  <form class="card" @submit.prevent="register">
    <h2>Register a device</h2>
    <p class="muted">
      On a computer, run <code>amana remote init</code> and copy the key it prints; the Android app
      shows its key on its first screen.
    </p>
    <label>Device key</label>
    <input v-model="key" type="text" placeholder="64 hexadecimal characters" autocomplete="off">
    <label>Name</label>
    <input v-model="label" type="text" placeholder="e.g. phone, laptop (CLI)">
    <p><button class="btn primary" type="submit">Register</button></p>
  </form>
</template>
