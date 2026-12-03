<script setup>
import { onMounted, ref } from 'vue';
import { act, api } from '../api.js';
import { size, when } from '../format.js';
import Icon from '../components/Icon.vue';
import Secret from '../components/Secret.vue';

const accounts = ref([]);
const name = ref('');
const invitation = ref(null);

const load = async () => { accounts.value = (await act(() => api('GET', '/api/admin/accounts'))) ?? []; };

async function invite() {
  const r = await act(() => api('POST', '/api/admin/accounts', { name: name.value }));
  if (!r) return;
  invitation.value = { ...r, code: r.token.split(':')[1] };
  name.value = '';
  await load();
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
    </div>
  </div>

  <form class="card" @submit.prevent="invite">
    <h2>Invite a person</h2>
    <p class="muted">
      Reserves an account and gives a single-use enrollment token. The person opens this page,
      chooses “Create my account” and pastes the code.
    </p>
    <div class="row">
      <input v-model="name" class="grow" type="text" placeholder="account name (lowercase letters, digits, dashes)">
      <button class="btn primary" type="submit"><Icon name="plus" :size="18" /> Create the invitation</button>
    </div>
    <div v-if="invitation">
      <p>Account <strong>{{ invitation.name }}</strong> reserved until {{ when(invitation.expires) }}.</p>
      <Secret title="Enrollment code (this page)" :value="invitation.code" />
      <Secret title="Full token (for the CLI: amana remote enroll)" :value="invitation.token" />
    </div>
  </form>
</template>
