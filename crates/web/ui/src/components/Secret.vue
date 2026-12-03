<script setup>
import { toast } from '../store.js';

defineProps({ title: String, value: String });
const copy = (value) => navigator.clipboard.writeText(value).then(() => toast('Copied'));
</script>

<template>
  <div class="secret">
    <strong>{{ title }}</strong>
    <div>
      <span class="mono">{{ value }}</span>
      <button class="link" @click="copy(value)">copy</button>
    </div>
  </div>
</template>
