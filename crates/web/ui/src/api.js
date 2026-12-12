import { state, toast } from './store.js';

export class ApiError extends Error {}

// Calls the daemon. `body` is sent as JSON; `raw` is sent as is (an uploaded file).
export async function api(method, url, body, raw) {
  const headers = {};
  if (state.session) headers['X-CSRF-Token'] = state.session.csrf;
  let payload = raw;
  if (body !== undefined) {
    headers['Content-Type'] = 'application/json';
    payload = JSON.stringify(body);
  }
  const res = await fetch(url, { method, headers, body: payload, credentials: 'same-origin' });
  const text = await res.text();
  let data = null;
  try { data = text ? JSON.parse(text) : null; } catch { /* not JSON */ }
  if (res.status === 401 && state.session && url !== '/api/login') {
    state.session = null;
    throw new ApiError('Your session has ended: sign in again.');
  }
  if (!res.ok) throw new ApiError((data && data.message) || res.statusText);
  return data;
}

// Starts a download, after checking that the file can be read: a link alone would only give the
// browser's "failed" when the data is not available, with no word of why. Only the beginning of
// the file is fetched for the check, then the real download is the browser's.
export async function download(url) {
  const stop = new AbortController();
  try {
    const res = await fetch(url, { credentials: 'same-origin', signal: stop.signal });
    if (!res.ok) {
      let message = res.statusText;
      try { message = (await res.json()).message || message; } catch { /* not JSON */ }
      toast(message, true);
      return;
    }
  } catch (e) {
    toast(e.message, true);
    return;
  } finally { stop.abort(); }
  const link = document.createElement('a');
  link.href = url;
  link.download = '';
  document.body.appendChild(link);
  link.click();
  link.remove();
}

// Runs an action; a failure is shown to the person and gives `undefined`.
export async function act(work, done) {
  try {
    const result = await work();
    if (done) toast(done);
    return result;
  } catch (e) {
    toast(e.message, true);
  }
}

export const query = (o) => new URLSearchParams(o).toString();

// Several files in one version of the space: the body is the length of the list (4 bytes), the
// list (`[{path, size}]`, JSON), then the files one after the other. `items` is [{path, file}].
export function uploadMany(space, items, onProgress) {
  const list = new TextEncoder().encode(JSON.stringify(items.map((i) => ({ path: i.path, size: i.file.size }))));
  const length = new Uint8Array(4);
  new DataView(length.buffer).setUint32(0, list.length);
  return upload('/api/files/upload-many?' + query({ space }), new Blob([length, list, ...items.map((i) => i.file)]), onProgress);
}

// Uploads a file with progress (fetch cannot report it): `onProgress` gets a fraction in [0, 1].
export function upload(url, file, onProgress) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open('PUT', url);
    xhr.withCredentials = true;
    if (state.session) xhr.setRequestHeader('X-CSRF-Token', state.session.csrf);
    xhr.upload.onprogress = (e) => e.lengthComputable && onProgress(e.loaded / e.total);
    xhr.onerror = () => reject(new ApiError('Network error'));
    xhr.onload = () => {
      if (xhr.status >= 200 && xhr.status < 300) return resolve();
      let message = xhr.statusText;
      try { message = JSON.parse(xhr.responseText).message || message; } catch { /* not JSON */ }
      reject(new ApiError(message));
    };
    xhr.send(file);
  });
}
