import { reactive } from 'vue';

// Shared state: the signed-in session ({ account, admin, csrf } or null) and the toast.
export const state = reactive({
  session: null,
  ready: false,
  toast: { text: '', error: false, show: false },
});

let timer;
export function toast(text, error = false) {
  state.toast = { text, error, show: true };
  clearTimeout(timer);
  timer = setTimeout(() => (state.toast.show = false), error ? 6000 : 2500);
}
