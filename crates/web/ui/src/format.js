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
