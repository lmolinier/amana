<script setup>
import { computed, onMounted, ref } from 'vue';
import { act, api } from './api.js';
import { state } from './store.js';
import Login from './views/Login.vue';
import Files from './views/Files.vue';
import Shares from './views/Shares.vue';
import Devices from './views/Devices.vue';
import Network from './views/Network.vue';
import Admin from './views/Admin.vue';

const TABS = [
  ['files', 'Files', Files],
  ['shares', 'Shares', Shares],
  ['devices', 'Devices', Devices],
  ['network', 'Network & community', Network],
  ['admin', 'Accounts', Admin],
];

const tab = ref('files');
const tabs = computed(() => TABS.filter(([id]) => id !== 'admin' || state.session?.admin));
const current = computed(() => TABS.find(([id]) => id === tab.value)[2]);

async function signOut() {
  await act(() => api('POST', '/api/logout', {}));
  state.session = null;
}

function signedIn(info) {
  state.session = info;
  tab.value = 'files';
}

onMounted(async () => {
  try {
    const res = await fetch('/api/session', { credentials: 'same-origin' });
    if (res.ok) state.session = await res.json();
  } catch { /* offline */ }
  state.ready = true;
});
</script>

<template>
  <template v-if="state.ready">
    <Login v-if="!state.session" @signed-in="signedIn" />
    <template v-else>
      <header class="top">
        <h1><picture class="logo">
          <source srcset="/logo-horizontal-dark.svg" media="(prefers-color-scheme: dark)">
          <img src="/logo-horizontal-light.svg" alt="Amana" height="28">
        </picture></h1>
        <nav>
          <button v-for="[id, name] in tabs" :key="id" :class="{ on: id === tab }" @click="tab = id">{{ name }}</button>
        </nav>
        <span class="who">{{ state.session.account }} <button class="link" @click="signOut">Sign out</button></span>
      </header>
      <main>
        <component :is="current" :key="tab + state.session.account" />
      </main>
    </template>
  </template>
  <div id="toast" role="status" :class="{ show: state.toast.show, err: state.toast.error }">{{ state.toast.text }}</div>
</template>
