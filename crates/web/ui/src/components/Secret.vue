<script setup>
import Icon from './Icon.vue';
import { toast } from '../store.js';

defineProps({ title: String, value: String });
const copy = (value) => navigator.clipboard.writeText(value).then(() => toast('Copied'));
</script>

<template>
  <div class="secret">
    <strong>{{ title }}</strong>
    <div class="row">
      <span class="mono grow">{{ value }}</span>
      <button class="btn" @click="copy(value)"><Icon name="check" :size="16" /> Copy</button>
    </div>
  </div>
</template>
