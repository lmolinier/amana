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

// A dialog in place of the browser's confirm() and prompt(): `ask` gives true/false, `askText` the
// text typed (or null).
export const dialog = reactive({
  open: false, title: '', message: '', confirm: 'OK', danger: false, input: false, value: '', placeholder: '',
});
let resolveDialog = null;

function show(options) {
  Object.assign(dialog, { message: '', confirm: 'OK', danger: false, input: false, value: '', placeholder: '' }, options, { open: true });
  return new Promise((resolve) => { resolveDialog = resolve; });
}

export function closeDialog(result) {
  dialog.open = false;
  resolveDialog?.(result);
  resolveDialog = null;
}

export const ask = (title, message, confirm = 'OK', danger = false) =>
  show({ title, message, confirm, danger }).then(Boolean);
export const askText = (title, value = '', confirm = 'OK', placeholder = '') =>
  show({ title, value, confirm, placeholder, input: true });
