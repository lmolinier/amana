<script setup>
import { onMounted, ref } from 'vue';
import { act, api } from '../api.js';
import Secret from '../components/Secret.vue';

const emit = defineEmits(['signed-in']);
const mode = ref('login');

const account = ref('admin');
const passphrase = ref('');
async function signIn() {
  const info = await act(() => api('POST', '/api/login', { account: account.value, passphrase: passphrase.value }));
  if (info) emit('signed-in', info);
}

const code = ref('');
const newPassphrase = ref('');
const deviceKey = ref('');
const label = ref('');
const enrolled = ref(null);

// An invitation link (or QR code) opens the sign-up form with its code filled in. The code is in
// the fragment, which the browser never sends; it is taken out of the address at once.
onMounted(() => {
  const invite = new URLSearchParams(location.hash.slice(1)).get('invite');
  if (!invite) return;
  code.value = invite;
  mode.value = 'register';
  history.replaceState(null, '', location.pathname + location.search);
});
async function register() {
  enrolled.value = await act(() => api('POST', '/api/register', {
    code: code.value, passphrase: newPassphrase.value, device_key: deviceKey.value, label: label.value,
  }));
}
</script>

<template>
  <div class="login-page"><div class="card login">
    <h2><picture class="logo">
          <source srcset="/logo-horizontal-dark.svg" media="(prefers-color-scheme: dark)">
          <img src="/logo-horizontal-light.svg" alt="Amana" height="44">
        </picture></h2>
    <div class="tabs">
      <button :class="{ on: mode === 'login' }" @click="mode = 'login'">Sign in</button>
      <button :class="{ on: mode === 'register' }" @click="mode = 'register'">Create my account</button>
    </div>

    <form v-if="mode === 'login'" @submit.prevent="signIn">
      <label>Account (<code>admin</code> for the daemon itself)</label>
      <input v-model="account" type="text" autocomplete="username">
      <label>Passphrase</label>
      <input v-model="passphrase" type="password" autocomplete="current-password">
      <p class="muted">Signing in to a locked account also unlocks it.</p>
      <button class="btn primary" type="submit">Sign in</button>
    </form>

    <form v-else @submit.prevent="register">
      <p class="muted">
        The administrator gives you an invitation (a QR code or a link), or an enrollment code.
      </p>
      <label>Enrollment code</label>
      <input v-model="code" type="text" autocomplete="off">
      <label>Choose a passphrase</label>
      <input v-model="newPassphrase" type="password" autocomplete="new-password">
      <details>
        <summary class="muted">I already have a device key (optional)</summary>
        <label>Key of your first device</label>
        <input v-model="deviceKey" type="text" autocomplete="off" placeholder="64 hexadecimal characters">
        <div class="muted">Run <code>amana remote init</code> on the device (CLI). Without it, you sign in here and connect your phone afterwards.</div>
        <label>Device name</label>
        <input v-model="label" type="text" placeholder="e.g. my laptop (CLI)">
      </details>
      <p><button class="btn primary" type="submit">Create my account</button></p>
      <div v-if="enrolled">
        <p>Account <strong>{{ enrolled.account }}</strong> created. You can sign in now.</p>
        <Secret title="Recovery phrase — write it down, it is shown only once" :value="enrolled.recovery_phrase" />
      </div>
    </form>
  </div></div>
</template>
