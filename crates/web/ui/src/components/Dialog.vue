<script setup>
import { nextTick, ref, watch } from 'vue';
import { dialog, closeDialog } from '../store.js';

const field = ref(null);
const value = ref('');

watch(() => dialog.open, async (open) => {
  if (!open) return;
  value.value = dialog.value ?? '';
  await nextTick();
  field.value?.focus();
  field.value?.select();
});

const submit = () => closeDialog(dialog.input ? value.value : true);
</script>

<template>
  <div v-if="dialog.open" class="scrim" @mousedown.self="closeDialog(null)" @keydown.esc="closeDialog(null)">
    <form class="dialog" role="dialog" aria-modal="true" @submit.prevent="submit">
      <h2>{{ dialog.title }}</h2>
      <p v-if="dialog.message" class="muted">{{ dialog.message }}</p>
      <input v-if="dialog.input" ref="field" v-model="value" type="text" :placeholder="dialog.placeholder">
      <div class="row end">
        <button type="button" class="btn" @click="closeDialog(null)">Cancel</button>
        <button type="submit" class="btn" :class="dialog.danger ? 'danger-fill' : 'primary'">{{ dialog.confirm }}</button>
      </div>
    </form>
  </div>
</template>
