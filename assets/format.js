// Human-readable formatting shared by every view. Mirrors `src/format.rs` where it overlaps.

export function isNum(value) {
  return typeof value === 'number' && Number.isFinite(value);
}

export function esc(value) {
  return String(value ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

export function count(value) {
  if (!isNum(value)) return '—';
  const v = Math.max(0, value);
  if (v < 1000) return Math.abs(v - Math.round(v)) < 0.05 ? v.toFixed(0) : v.toFixed(1);
  if (v < 1e6) return `${(v / 1e3).toFixed(2)}k`;
  if (v < 1e9) return `${(v / 1e6).toFixed(2)}M`;
  return `${(v / 1e9).toFixed(2)}B`;
}

export function rate(value) {
  return isNum(value) ? count(value) : '—';
}

export function num(value, digits = 1) {
  return isNum(value) ? value.toFixed(digits) : '—';
}

export function signed(value, digits = 0) {
  if (!isNum(value)) return '—';
  const text = value.toFixed(digits);
  return value > 0 ? `+${text}` : text;
}

// Whole-second spans for chart axes and window controls: "30s", "2m", "2m 30s", "60m", "4h", "24h".
export function spanSecs(secs) {
  if (!isNum(secs) || secs < 0) return '—';
  const total = Math.round(secs);
  if (total <= 60) return `${total}s`;
  if (total <= 3600) {
    const mins = Math.floor(total / 60);
    const rem = total % 60;
    return rem ? `${mins}m ${String(rem).padStart(2, '0')}s` : `${mins}m`;
  }
  const minutes = Math.round(total / 60);
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest ? `${hours}h ${String(rest).padStart(2, '0')}m` : `${hours}h`;
}

export function windowLabel(windowMs) {
  return spanSecs(isNum(windowMs) ? windowMs / 1000 : 0);
}

// Seconds -> "12.3 ms", "850 ms", "1.42 s", "2m 05s".
export function durationSecs(secs) {
  if (!isNum(secs) || secs < 0) return '—';
  if (secs < 1) {
    const ms = secs * 1000;
    if (ms < 10) return `${ms.toFixed(1)} ms`;
    const roundedMs = Math.round(ms);
    return roundedMs >= 1000 ? '1.00 s' : `${roundedMs} ms`;
  }
  if (secs < 60) {
    const text = secs.toFixed(2);
    if (Number(text) < 60) return `${text} s`;
  }
  const totalSecs = Math.round(secs);
  const mins = Math.floor(totalSecs / 60);
  const rem = totalSecs % 60;
  return `${mins}m ${String(rem).padStart(2, '0')}s`;
}

// Milliseconds -> same rules as durationSecs (matches Rust `duration_ms`).
export function durationMs(ms) {
  return durationSecs(isNum(ms) ? ms / 1000 : null);
}

// Fraction (0..1) -> "63.7%".
export function pct(fraction, digits = 1) {
  return isNum(fraction) ? `${(fraction * 100).toFixed(digits)}%` : '—';
}

// Value already in percent units (0..100) -> "63.7%".
export function pctValue(value, digits = 1) {
  return isNum(value) ? `${value.toFixed(digits)}%` : '—';
}

export function bytes(value) {
  if (!isNum(value) || value < 0) return '—';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let v = value;
  let idx = 0;
  while (v >= 1024 && idx < units.length - 1) {
    v /= 1024;
    idx += 1;
  }
  return idx === 0 ? `${v.toFixed(0)} ${units[idx]}` : `${v.toFixed(2)} ${units[idx]}`;
}

// Cumulative process time: "12.3 s", "2m 05s", "1h 02m 03s", "2d 03h 04m 05s".
// Days are unbounded rather than rolling into weeks/months, which have variable lengths.
export function cpuTime(secs) {
  if (!isNum(secs) || secs < 0) return '—';
  if (secs < 60) return `${secs.toFixed(1)} s`;
  const total = Math.round(secs);
  const pad = (n) => String(n).padStart(2, '0');
  const days = Math.floor(total / 86400);
  const hours = Math.floor((total % 86400) / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  if (days > 0) return `${days}d ${pad(hours)}h ${pad(minutes)}m ${pad(seconds)}s`;
  if (hours > 0) return `${hours}h ${pad(minutes)}m ${pad(seconds)}s`;
  return `${minutes}m ${pad(seconds)}s`;
}

export function uptime(secs) {
  if (!isNum(secs) || secs < 0) return '—';
  const total = Math.floor(secs);
  if (total < 60) return `${total}s`;
  if (total < 3600) return `${Math.floor(total / 60)}m ${String(total % 60).padStart(2, '0')}s`;
  return `${Math.floor(total / 3600)}h ${String(Math.floor((total % 3600) / 60)).padStart(2, '0')}m`;
}

export function age(secs) {
  if (!isNum(secs)) return '—';
  if (secs < 10) return `${secs.toFixed(1)}s ago`;
  if (secs < 3600) return `${Math.round(secs)}s ago`;
  return uptime(secs) + ' ago';
}

export function clockHms(ms) {
  if (!isNum(ms)) return '--:--:--';
  const d = new Date(ms);
  const pad = (n) => String(n).padStart(2, '0');
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function truncate(text, max) {
  const chars = Array.from(String(text ?? ''));
  return chars.length <= max ? chars.join('') : chars.slice(0, max - 1).join('') + '…';
}

// Semantic colour class for a value where higher is worse.
export function levelHigh(value, warn, err) {
  if (!isNum(value)) return 'muted';
  if (value >= err) return 'err';
  if (value >= warn) return 'warn';
  return 'ok';
}

// Semantic colour class for a value where lower is worse (for example hit rate).
export function levelLow(value, warnBelow, errBelow) {
  if (!isNum(value)) return 'muted';
  if (value <= errBelow) return 'err';
  if (value <= warnBelow) return 'warn';
  return 'ok';
}

// Semantic colour class for a latency in seconds.
export function levelLatency(secs) {
  if (!isNum(secs)) return 'muted';
  if (secs >= 5) return 'err';
  if (secs >= 1) return 'warn';
  return 'ok';
}
