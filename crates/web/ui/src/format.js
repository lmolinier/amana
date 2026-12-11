export function size(n) {
  if (n == null) return '';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
  return (i ? n.toFixed(n < 10 ? 1 : 0) : n) + ' ' + units[i];
}

export const when = (secs) => (secs ? new Date(secs * 1000).toLocaleString() : '');

export const short = (id) => (id ? id.slice(0, 8) : '');

export const joinPath = (dir, name) => (dir ? dir + '/' + name : name);

const KINDS = {
  image: 'png jpg jpeg gif webp svg heic heif hif avif bmp tif tiff',
  video: 'mp4 mov mkv webm avi m4v 3gp 3g2 mts m2ts mpg mpeg',
  audio: 'mp3 wav flac ogg m4a aac opus',
  archive: 'zip tar gz tgz xz 7z rar bz2 zst',
  doc: 'pdf doc docx odt rtf txt md xls xlsx ods csv ppt pptx odp',
  code: 'rs js ts vue py go java kt c h cpp json toml yaml yml html css sh xml sql',
};

// The kind of a file, from its extension: it picks the icon and its colour.
export function kindOf(name) {
  const ext = name.includes('.') ? name.split('.').pop().toLowerCase() : '';
  return Object.keys(KINDS).find((k) => KINDS[k].split(' ').includes(ext)) || 'file';
}

// Is this a video? What the node knows of the file says so; else its extension does (a video the
// node has not looked at yet).
export const isVideo = (name, meta) => !!meta?.video || kindOf(name) === 'video';

// A duration in seconds as `1:05` or `1:02:03`.
export function clock(secs) {
  if (secs == null) return '';
  const h = Math.floor(secs / 3600), m = Math.floor((secs % 3600) / 60), s = Math.floor(secs % 60);
  const two = (n) => String(n).padStart(2, '0');
  return h ? `${h}:${two(m)}:${two(s)}` : `${m}:${two(s)}`;
}

// A relative date: "just now", "3 h ago", "yesterday", then the date.
export function ago(secs) {
  if (!secs) return '';
  const diff = Date.now() / 1000 - secs;
  if (diff < 60) return 'just now';
  if (diff < 3600) return Math.floor(diff / 60) + ' min ago';
  if (diff < 86400) return Math.floor(diff / 3600) + ' h ago';
  if (diff < 172800) return 'yesterday';
  return new Date(secs * 1000).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
}
