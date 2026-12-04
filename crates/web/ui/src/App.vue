<script setup>
import { computed, onMounted, ref } from 'vue';
import { act, api } from './api.js';
import { state } from './store.js';
import Icon from './components/Icon.vue';
import Dialog from './components/Dialog.vue';
import Login from './views/Login.vue';
import { APPS } from './apps.js';
import Shares from './views/Shares.vue';
import Devices from './views/Devices.vue';
import Network from './views/Network.vue';
import Admin from './views/Admin.vue';
import Maintenance from './views/Maintenance.vue';

const MANAGE = [
  { id: 'shares', name: 'Shares', icon: 'share', component: Shares },
  { id: 'devices', name: 'Devices', icon: 'devices', component: Devices },
  { id: 'network', name: 'Network & community', icon: 'network', component: Network },
  { id: 'maintenance', name: 'Maintenance', icon: 'wrench', component: Maintenance },
  { id: 'admin', name: 'Accounts', icon: 'users', component: Admin, admin: true },
];

const tab = ref('files');
const manage = computed(() => MANAGE.filter((t) => !t.admin || state.session?.admin));
const current = computed(() => [...APPS, ...MANAGE].find((t) => t.id === tab.value).component);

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
    <div v-else class="shell">
      <aside class="side">
        <div class="brand">
          <picture class="logo">
            <source srcset="/logo-horizontal-dark.svg" media="(prefers-color-scheme: dark)">
            <img src="/logo-horizontal-light.svg" alt="Amana" height="30">
          </picture>
        </div>
        <nav>
          <div class="group">Apps</div>
          <button v-for="t in APPS" :key="t.id" :class="{ on: t.id === tab }" @click="tab = t.id">
            <Icon :name="t.icon" /> {{ t.name }}
          </button>
          <div class="group">Manage</div>
          <button v-for="t in manage" :key="t.id" :class="{ on: t.id === tab }" @click="tab = t.id">
            <Icon :name="t.icon" /> {{ t.name }}
          </button>
        </nav>
        <div class="me">
          <span class="avatar">{{ state.session.account.slice(0, 1) }}</span>
          <div>
            <div class="name">{{ state.session.account }}</div>
            <div class="role">{{ state.session.admin ? 'Administrator' : 'Member' }}</div>
          </div>
          <button class="iconbtn" title="Sign out" @click="signOut"><Icon name="logout" /></button>
        </div>
      </aside>
      <main>
        <component :is="current" :key="tab + state.session.account" />
      </main>
    </div>
  </template>
  <Dialog />
  <div id="toast" role="status" :class="{ show: state.toast.show, err: state.toast.error }">{{ state.toast.text }}</div>
</template>
