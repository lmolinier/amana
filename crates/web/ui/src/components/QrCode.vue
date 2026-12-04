<script setup>
import { computed } from 'vue';
import qrcode from 'qrcode-generator';

// A QR code drawn as one SVG path (no markup from the library is injected into the page).
const props = defineProps({ text: { type: String, required: true }, size: { type: Number, default: 220 } });

const drawing = computed(() => {
  const qr = qrcode(0, 'M');
  qr.addData(props.text);
  qr.make();
  const n = qr.getModuleCount();
  let d = '';
  for (let y = 0; y < n; y++) for (let x = 0; x < n; x++) if (qr.isDark(y, x)) d += `M${x + 4} ${y + 4}h1v1h-1z`;
  return { d, side: n + 8 };
});
</script>

<template>
  <svg :width="size" :height="size" :viewBox="`0 0 ${drawing.side} ${drawing.side}`" shape-rendering="crispEdges" role="img" aria-label="Pairing code as a QR code">
    <rect width="100%" height="100%" fill="#fff" />
    <path :d="drawing.d" fill="#000" />
  </svg>
</template>
