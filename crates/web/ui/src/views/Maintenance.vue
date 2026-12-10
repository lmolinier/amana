<script setup>
import { onBeforeUnmount, onMounted, ref } from 'vue';
import { act, api } from '../api.js';
import { ago, size } from '../format.js';
import { toast } from '../store.js';

const view = ref(null);
const gcReport = ref(null);
const packInfo = ref(null);
const busy = ref('');
const jobs = ref(null);
const indexes = ref([]);
let timer = null;
let jobsTimer = null;

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;
const form = ref({ versions: '', days: '', cache: '', up: '', down: '', disk: '' });
// A rate is shown in MiB/s; empty = unlimited, 0 = paused.
const rateText = (r) => (!r || r.mode === 'unlimited' ? '' : r.mode === 'paused' ? '0' : String(Math.round((r.bytes_per_sec / MIB) * 100) / 100));
const rateOf = (t) => {
  const s = String(t ?? '').trim().replace(',', '.');
  if (s === '') return { mode: 'unlimited' };
  const n = Number(s);
  if (!Number.isFinite(n) || n < 0) throw new Error(`“${t}” is not a rate in MiB/s`);
  return n === 0 ? { mode: 'paused' } : { mode: 'limited', bytes_per_sec: Math.max(1, Math.round(n * MIB)) };
};
const rateLabel = (r) => (!r || r.mode === 'unlimited' ? 'unlimited' : r.mode === 'paused' ? 'paused' : size(r.bytes_per_sec) + '/s');

function fill() {
  const p = view.value.retention.policy;
  const d = view.value.limits.policy;
  form.value = {
    versions: p.keep_versions ?? '', days: p.keep_days ?? '',
    cache: p.cache_max_bytes == null ? '' : String(Math.round((p.cache_max_bytes / GIB) * 100) / 100),
    up: rateText(d.default?.up), down: rateText(d.default?.down), disk: rateText(d.disk),
  };
}

async function load(refill = true) {
  const v = await act(() => api('GET', '/api/maintenance'));
  if (!v) return;
  view.value = v;
  if (refill) fill();
  clearTimeout(timer);
  if (v.status.scrub.in_progress) timer = setTimeout(() => load(false), 3000);
}

async function loadJobs() {
  clearTimeout(jobsTimer);
  try { jobs.value = await api('GET', '/api/maintenance/jobs'); } catch { /* the next poll tries again */ }
  try { indexes.value = await api('GET', '/api/maintenance/jobs/index'); } catch { /* the next poll tries again */ }
  const active = jobs.value?.jobs.some((j) => j.state === 'running');
  jobsTimer = setTimeout(loadJobs, active ? 2000 : 10000);
}

async function pauseJobs(kind) {
  const v = await act(() => api('POST', '/api/maintenance/jobs/pause', { kind }));
  if (v) jobs.value = v;
}

async function resumeJobs(kind) {
  const v = await act(() => api('POST', '/api/maintenance/jobs/resume', { kind }), 'Work resumed');
  if (v) { jobs.value = v; await loadJobs(); }
}

const jobText = (j) => {
  if (j.state === 'running') return `running ${j.done} / ${j.total}`;
  if (j.state === 'paused') return `paused at ${j.done} / ${j.total}`;
  if (j.state === 'failed') return `failed: ${j.error || 'unknown error'}`;
  return j.total ? `up to date (${j.done} made in the last pass)` : 'up to date';
};
async function buildNow() {
  await act(() => api('POST', '/api/maintenance/rescan'), 'Looking for the work that is waiting');
  await loadJobs();
}

async function rebuild(kind) {
  if (!confirm(`Forget the ${kind} records and make them again?`)) return;
  const v = await act(() => api('POST', '/api/maintenance/jobs/rebuild', { kind }), `${kind} will be made again`);
  if (v) { jobs.value = v; await loadJobs(); }
}

const percent = (s) => (s.pictures ? Math.min(100, Math.round((100 * s.done) / s.pictures)) : 0);
const indexKinds = () => [...new Set(indexes.value.filter((s) => s.enabled).map((s) => s.kind))];
const isPaused = (kind) => jobs.value && (jobs.value.paused_all || jobs.value.paused.includes(kind));
const kinds = () => [...new Set((jobs.value?.jobs ?? []).map((j) => j.kind))];

async function run(label, call, done) {
  busy.value = label;
  try { return await act(call, done); } finally { busy.value = ''; }
}

async function verify() {
  const s = await act(() => api('POST', '/api/maintenance/verify'), 'Check started');
  if (s) await load(false);
}

async function gc(dry, hosted) {
  const r = await run('gc', () => api('POST', '/api/maintenance/gc', { dry_run: dry, hosted }));
  if (r) { gcReport.value = r; if (!dry) await load(false); }
}

async function pack(statsOnly) {
  const r = await run('pack', () => api('POST', '/api/maintenance/pack', { stats_only: statsOnly }));
  if (r) packInfo.value = r;
}

async function rescan() {
  if (await run('rescan', () => api('POST', '/api/maintenance/rescan'), 'Every file was looked at again')) toast('Missing thumbnails and plugin work are being made');
}

const change = (text, scale = 1) => {
  const t = String(text ?? '').trim();
  if (t === '') return { change: 'clear' };
  const n = Number(t.replace(',', '.'));
  if (!Number.isFinite(n) || n <= 0) throw new Error(`“${text}” is not a positive number`);
  return { change: 'set', value: Math.round(n * scale) };
};

async function saveRetention() {
  const f = form.value;
  const r = await act(() => api('POST', '/api/maintenance/retention', {
    versions: change(f.versions), days: change(f.days), cache_max_bytes: change(f.cache, GIB),
  }), 'Retention saved');
  if (r) await load();
}

async function saveLimits() {
  const f = form.value;
  const r = await act(async () => api('POST', '/api/maintenance/limits', { up: rateOf(f.up), down: rateOf(f.down), disk: rateOf(f.disk) }), 'Limits saved');
  if (r) await load();
}

async function removeWindow(rule) {
  if (await act(() => api('POST', '/api/maintenance/limits/remove', { name: rule.name }), 'Time window removed')) await load();
}

onMounted(() => { load(); loadJobs(); });
onBeforeUnmount(() => { clearTimeout(timer); clearTimeout(jobsTimer); });
</script>

<template>
  <template v-if="view">
    <div class="page-head">
      <div>
        <h1>Maintenance</h1>
        <div class="sub">Integrity, cleaning, retention and speed of this node.</div>
      </div>
    </div>

    <div class="card">
      <h2>Integrity check</h2>
      <p class="muted">Re-reads every stored chunk, repairs what is damaged from the other nodes, and does it by itself regularly.</p>
      <div class="facts">
        <div><b>{{ view.status.scrub.checked }}</b> checked</div>
        <div><b>{{ size(view.status.scrub.bytes) }}</b> read</div>
        <div><b>{{ view.status.scrub.corrupt }}</b> damaged</div>
        <div><b>{{ view.status.scrub.repaired }}</b> repaired</div>
      </div>
      <p v-if="view.status.scrub.in_progress"><span class="dot warn"></span> check in progress…</p>
      <p v-else class="muted">
        {{ view.status.scrub.last_completed ? 'Last complete check ' + ago(view.status.scrub.last_completed) : 'No complete check yet' }}
      </p>
      <p v-if="view.status.scrub.unrepaired.length" class="error">
        {{ view.status.scrub.unrepaired.length }} chunk(s) lost and nobody could return them: your files may be unreadable.
      </p>
      <p v-if="view.status.scrub.presence_error" class="error">{{ view.status.scrub.presence_error }}</p>
      <div class="row end">
        <button class="btn" :disabled="view.status.scrub.in_progress" @click="verify">Check now</button>
        <button class="btn" :disabled="busy === 'rescan'" @click="rescan">Look at every file again</button>
      </div>
    </div>

    <div class="card" v-if="jobs">
      <h2>Background work</h2>
      <p class="muted">Thumbnails and indexes (places, dates, place names) of the spaces this node owns. A pause lasts until it is lifted or the daemon restarts.</p>
      <p v-if="jobs.paused_all" class="error">All background work is paused.</p>
      <p v-if="!jobs.jobs.length" class="muted">Nothing has run since the daemon started.</p>
      <table v-else class="table">
        <tbody>
          <tr v-for="j in jobs.jobs" :key="j.account + j.kind + j.space">
            <td><b>{{ j.kind }}</b></td>
            <td>{{ j.space }}</td>
            <td>
              <span class="dot" :class="{ warn: j.state === 'running' || j.state === 'paused', err: j.state === 'failed' }"></span>
              {{ jobText(j) }}<span v-if="j.failed" class="muted"> · {{ j.failed }} left for later</span>
            </td>
            <td class="muted">{{ j.finished ? ago(j.finished) : '' }}</td>
          </tr>
        </tbody>
      </table>
      <h3 v-if="indexes.length">Indexes</h3>
      <p v-if="indexes.length" class="muted">Pictures that have their record, and, of those, the ones that say something (a position, a place name, a date). A picture without a position in its file counts as done.</p>
      <table v-if="indexes.length" class="table">
        <tbody>
          <tr v-for="s in indexes" :key="s.account + s.kind + s.space">
            <td><b>{{ s.kind }}</b></td>
            <td>{{ s.space }}</td>
            <td v-if="!s.enabled" class="muted" colspan="2">off in this space</td>
            <template v-else>
              <td style="width: 40%">
                <progress :value="s.done" :max="s.pictures || 1" style="width: 100%"></progress>
              </td>
              <td>{{ s.done }} / {{ s.pictures }} ({{ percent(s) }} %) · {{ s.with_data }} with something to say</td>
            </template>
          </tr>
        </tbody>
      </table>
      <div class="row end">
        <button class="btn" :disabled="busy === 'rescan'" @click="buildNow">Build now</button>
        <button v-for="k in indexKinds()" :key="'r' + k" class="btn" @click="rebuild(k)">Rebuild {{ k }}</button>
        <template v-for="k in kinds()" :key="k">
          <button v-if="isPaused(k)" class="btn" :disabled="jobs.paused_all" @click="resumeJobs(k)">Resume {{ k }}</button>
          <button v-else class="btn" @click="pauseJobs(k)">Pause {{ k }}</button>
        </template>
        <button v-if="jobs.paused_all || jobs.paused.length" class="btn" @click="resumeJobs(null)">Resume all</button>
        <button v-else class="btn" @click="pauseJobs(null)">Pause all</button>
      </div>
    </div>

    <div class="card">
      <h2>Cleaning</h2>
      <p class="muted">Deletes the chunks that no version of your spaces uses any more (after a deletion, or old versions released by the retention).</p>
      <div class="row end">
        <button class="btn" :disabled="busy === 'gc'" @click="gc(true, false)">See what would go</button>
        <button class="btn" :disabled="busy === 'gc'" @click="gc(false, false)">Clean this node</button>
        <button class="btn" :disabled="busy === 'gc'" @click="gc(false, true)">Clean this node and the hosts</button>
      </div>
      <div v-if="gcReport">
        <p>
          {{ gcReport.referenced }} chunk(s) in use; {{ gcReport.local_orphans }} unused, {{ size(gcReport.local_bytes) }}
          {{ gcReport.dry_run ? '(nothing deleted: preview)' : 'deleted' }}.
          <template v-if="gcReport.skipped_recent"> {{ gcReport.skipped_recent }} too recent, kept.</template>
        </p>
        <p v-for="h in gcReport.hosts" :key="h.host" class="muted">
          Host {{ h.host }}: {{ h.error ? 'failed (' + h.error + ')' : `${h.orphans} unused, ${h.dropped} dropped` }}
        </p>
      </div>
      <p v-else-if="view.status.last_gc" class="muted">Last cleaning {{ ago(view.status.last_gc.at) }}.</p>
    </div>

    <div class="card">
      <h2>Packing</h2>
      <p class="muted">Groups small chunks into packs, and compacts the packs that hold mostly deleted data, to give the space back to the disk.</p>
      <div class="row end">
        <button class="btn" :disabled="busy === 'pack'" @click="pack(true)">Measure</button>
        <button class="btn" :disabled="busy === 'pack'" @click="pack(false)">Pack now</button>
      </div>
      <div v-if="packInfo" class="facts">
        <div><b>{{ packInfo.local.loose_chunks }}</b> loose chunks ({{ size(packInfo.local.loose_bytes) }})</div>
        <div><b>{{ packInfo.local.pack_files }}</b> packs ({{ size(packInfo.local.packed_bytes) }})</div>
        <div><b>{{ size(packInfo.local.dead_bytes) }}</b> reclaimable</div>
        <div v-if="!packInfo.stats_only"><b>{{ size(packInfo.done.reclaimed_bytes) }}</b> reclaimed</div>
      </div>
    </div>

    <form class="card" @submit.prevent="saveRetention">
      <h2>Retention</h2>
      <p class="muted">Which old versions of your files are kept. Empty = no limit; what is released is deleted by the next cleaning.</p>
      <label>Keep at least the last N versions of each space</label>
      <input v-model="form.versions" type="text" inputmode="numeric">
      <label>Keep the versions of the last N days</label>
      <input v-model="form.days" type="text" inputmode="numeric">
      <label>Read cache of the spaces shared with you (GiB)</label>
      <input v-model="form.cache" type="text" inputmode="decimal">
      <table v-if="view.retention.spaces.length">
        <thead><tr><th>Space</th><th class="num">Versions</th><th class="num">Kept</th></tr></thead>
        <tbody><tr v-for="s in view.retention.spaces" :key="s.space"><td>{{ s.space }}</td><td class="num">{{ s.versions }}</td><td class="num">{{ s.retained }}</td></tr></tbody>
      </table>
      <div class="row end"><button class="btn primary" type="submit">Save</button></div>
    </form>

    <form class="card" @submit.prevent="saveLimits">
      <h2>Speed</h2>
      <p class="muted">
        Sent {{ size(view.limits.sent_bytes) }} · received {{ size(view.limits.received_bytes) }} since the network started.
        Now: up {{ rateLabel(view.limits.effective.up) }}, down {{ rateLabel(view.limits.effective.down) }}{{ view.limits.active_rule ? ` (window “${view.limits.active_rule}”)` : '' }}.
        Empty = unlimited, 0 = paused.
      </p>
      <label>Upload (MiB/s)</label>
      <input v-model="form.up" type="text" inputmode="decimal">
      <label>Download (MiB/s)</label>
      <input v-model="form.down" type="text" inputmode="decimal">
      <label>Disk, for the background tasks (MiB/s)</label>
      <input v-model="form.disk" type="text" inputmode="decimal">
      <table v-if="view.limits.policy.rules.length">
        <thead><tr><th>Time window</th><th>Up</th><th>Down</th><th></th></tr></thead>
        <tbody>
          <tr v-for="r in view.limits.policy.rules" :key="r.name">
            <td>{{ r.name }}</td><td>{{ rateLabel(r.limits.up) }}</td><td>{{ rateLabel(r.limits.down) }}</td>
            <td class="num"><button class="btn danger" type="button" @click="removeWindow(r)">Remove</button></td>
          </tr>
        </tbody>
      </table>
      <p class="muted">Time windows are added with <code>amana limits</code>.</p>
      <div class="row end"><button class="btn primary" type="submit">Save</button></div>
    </form>
  </template>
</template>
