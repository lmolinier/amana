<script setup>
import { computed, ref } from 'vue';
import { act, api } from '../api.js';
import { ask, toast } from '../store.js';
import Icon from './Icon.vue';
import Secret from './Secret.vue';

const props = defineProps({ space: Object, accounts: Array });
const emit = defineEmits(['changed']);

const chosen = ref([]);
const history = ref(false);
const memberToken = ref('');
const grant = ref(null);

const readerAccounts = computed(() => new Set(props.space.readers.map((r) => r.account).filter(Boolean)));
const candidates = computed(() => props.accounts.filter((a) => !readerAccounts.value.has(a.name)));
const copies = computed(() => props.space.copies);
const copiesClass = computed(() => {
  const c = copies.value;
  return c.copies >= c.wanted ? 'ok' : c.copies > 0 ? 'warn' : 'bad';
});

async function removeReader(r) {
  const who = r.account || r.fingerprint;
  if (!await ask(`Stop sharing ${props.space.name} with ${who}?`, 'The space key will rotate.', 'Remove', true)) return;
  const done = r.account
    ? await act(() => api('POST', '/api/shares/accounts/remove', { space: props.space.name, accounts: [r.account] }), 'Share removed')
    : await act(() => api('POST', '/api/shares/revoke', { space: props.space.name, member: r.member_id }), 'Reader removed');
  if (done) emit('changed');
}

async function share() {
  if (!chosen.value.length) return;
  const r = await act(() => api('POST', '/api/shares/accounts', {
    space: props.space.name, accounts: chosen.value, history: history.value,
  }));
  if (!r) return;
  if (r.skipped.length) toast('Locked accounts will need a new share once unlocked: ' + r.skipped.join(', '), true);
  else toast('Shared with ' + r.shared.join(', '));
  chosen.value = [];
  emit('changed');
}

async function createGrant() {
  grant.value = await act(() => api('POST', '/api/shares/member', {
    space: props.space.name, member_token: memberToken.value, history: false,
  }));
}
</script>

<template>
  <div class="card">
    <div class="row spread">
      <h2><Icon name="folder" :size="20" /> {{ space.name }}</h2>
      <span v-if="!copies" class="badge">not checked</span>
      <span v-else class="badge" :class="copiesClass">{{ copies.copies }} / {{ copies.wanted }} copies</span>
    </div>

    <table v-if="space.readers.length">
      <thead><tr><th>Reader</th><th>Fingerprint</th><th></th></tr></thead>
      <tbody>
        <tr v-for="r in space.readers" :key="r.member_id">
          <td><strong v-if="r.account">{{ r.account }}</strong><span v-else class="muted">outside the daemon</span></td>
          <td class="mono">{{ r.fingerprint }}</td>
          <td class="num"><button class="iconbtn danger" title="Remove" @click="removeReader(r)"><Icon name="x" :size="18" /></button></td>
        </tr>
      </tbody>
    </table>
    <p v-else class="muted">Not shared with anybody.</p>

    <div v-if="candidates.length">
      <h3>Share with accounts of this daemon</h3>
      <div class="checks">
        <label v-for="a in candidates" :key="a.name">
          <input v-model="chosen" type="checkbox" :value="a.name"> {{ a.name }}
          <span v-if="a.state === 'locked'" class="badge warn">locked</span>
        </label>
      </div>
      <div class="row">
        <label><input v-model="history" type="checkbox"> include the history</label>
        <button class="btn primary" @click="share"><Icon name="share" :size="16" /> Share</button>
      </div>
    </div>

    <h3>Share with someone outside the daemon</h3>
    <textarea v-model="memberToken" placeholder="amana-member:… (their identity token)"></textarea>
    <p><button class="btn" @click="createGrant">Create the grant</button></p>
    <div v-if="grant">
      <p>
        Grant for <span class="mono">{{ grant.recipient_fingerprint }}</span>: hand it over (accepted with
        <code>amana space accept</code>).
      </p>
      <Secret title="Grant" :value="grant.token" />
    </div>
  </div>
</template>
