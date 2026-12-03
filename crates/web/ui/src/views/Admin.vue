<script setup>
import { onMounted, ref } from 'vue';
import { act, api } from '../api.js';
import { size, when } from '../format.js';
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
  <div class="card">
    <h2>Accounts of this daemon</h2>
    <table>
      <thead>
        <tr><th>Name</th><th>State</th><th class="num">Spaces</th><th class="num">Stored</th><th class="num">Hosted</th><th class="num">Devices</th></tr>
      </thead>
      <tbody>
        <tr v-for="a in accounts" :key="a.name">
          <td>{{ a.name }}</td>
          <td><span class="badge" :class="a.state === 'open' ? 'ok' : 'warn'">{{ a.state }}</span></td>
          <td class="num">{{ a.spaces ?? '' }}</td>
          <td class="num">{{ size(a.stored) }}</td>
          <td class="num">{{ size(a.hosted) }}</td>
          <td class="num">{{ a.clients }}</td>
        </tr>
      </tbody>
    </table>
  </div>

  <form class="card" @submit.prevent="invite">
    <h2>Invite a person</h2>
    <p class="muted">
      Reserves an account and gives a single-use enrollment token. The person opens this page,
      chooses “Create my account” and pastes the code.
    </p>
    <input v-model="name" type="text" placeholder="account name (lowercase letters, digits, dashes)">
    <p><button class="btn primary" type="submit">Create the invitation</button></p>
    <div v-if="invitation">
      <p>Account <strong>{{ invitation.name }}</strong> reserved until {{ when(invitation.expires) }}.</p>
      <Secret title="Enrollment code (this page)" :value="invitation.code" />
      <Secret title="Full token (for the CLI: amana remote enroll)" :value="invitation.token" />
    </div>
  </form>
</template>
