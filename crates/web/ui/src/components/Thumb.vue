<script setup>
// A thumbnail made in the browser: the picture is fetched, scaled down and kept as a small blob,
// only once the tile is on screen (the daemon has no thumbnail service).
import { onBeforeUnmount, onMounted, ref } from 'vue';
import Icon from './Icon.vue';

const props = defineProps({ url: String, alt: String });
const src = ref('');
const box = ref(null);
let observer;
let gone = false;

const SIDE = 360;
let busy = 0;
const waiting = [];
const slot = () => new Promise((go) => { busy < 4 ? (busy++, go()) : waiting.push(go); });
const release = () => { const next = waiting.shift(); next ? next() : busy--; };

async function make() {
  await slot();
  try {
    if (gone) return;
    const res = await fetch(props.url, { credentials: 'same-origin' });
    if (!res.ok) return;
    const blob = await res.blob();
    let out = blob;
    try {
      const bitmap = await createImageBitmap(blob);
      const k = Math.min(1, SIDE / Math.min(bitmap.width, bitmap.height));
      const canvas = document.createElement('canvas');
      canvas.width = Math.max(1, Math.round(bitmap.width * k));
      canvas.height = Math.max(1, Math.round(bitmap.height * k));
      canvas.getContext('2d').drawImage(bitmap, 0, 0, canvas.width, canvas.height);
      bitmap.close();
      out = await new Promise((done) => canvas.toBlob((b) => done(b || blob), 'image/jpeg', 0.82));
    } catch { /* not decodable as a bitmap: show the file itself */ }
    if (!gone) src.value = URL.createObjectURL(out);
  } catch { /* the tile stays empty */ } finally {
    release();
  }
}

onMounted(() => {
  observer = new IntersectionObserver((entries) => {
    if (entries.some((e) => e.isIntersecting)) { observer.disconnect(); make(); }
  }, { rootMargin: '300px' });
  observer.observe(box.value);
});
onBeforeUnmount(() => {
  gone = true;
  observer?.disconnect();
  if (src.value) URL.revokeObjectURL(src.value);
});
</script>

<template>
  <span ref="box" class="thumb">
    <img v-if="src" :src="src" :alt="alt" loading="lazy">
    <span v-else class="ph"><Icon name="image" :size="28" /></span>
  </span>
</template>
