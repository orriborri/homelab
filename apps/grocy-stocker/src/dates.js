const pad = n => String(n).padStart(2, '0');
const SEP = String.raw`\s?[.,\-/]\s?`; // OCR often turns the dots of printed dates into commas

const real = (y, m, d) => { const date = new Date(Date.UTC(y, m - 1, d)); return date.getUTCFullYear() === y && date.getUTCMonth() === m - 1 && date.getUTCDate() === d; };
const year = s => (s.length === 2 ? 2000 + Number(s) : Number(s));

// Pulls plausible dates out of OCR text: dd.mm.yyyy, dd.mm.yy, and mm.yyyy (a month-only date means its last day).
// best is the earliest date that is not in the past, else the latest one found; null when there is none.
export function parseDates(text, today = new Date()) {
  const todayIso = today.toISOString().slice(0, 10);
  const found = new Set();
  const add = (y, m, d) => {
    if (y >= today.getUTCFullYear() - 1 && y <= today.getUTCFullYear() + 15 && real(y, m, d)) found.add(`${y}-${pad(m)}-${pad(d)}`);
  };
  const cleaned = text.replace(/(?<=\d)[Oo]|[Oo](?=\d)/g, '0'); // an O next to digits is a misread zero
  const full = [
    String.raw`(?<!\d)(\d{1,2})${SEP}(\d{1,2})${SEP}(\d{4}|\d{2})(?!\d)`,
    String.raw`(?<!\d)(\d{1,2}) (\d{1,2}) (\d{4})(?!\d)` // dots lost entirely; only trusted with a 4-digit year
  ];
  const rest = full.reduce((text, pattern) => text.replace(new RegExp(pattern, 'g'), (_, d, m, y) => {
    add(year(y), Number(m), Number(d));
    return ' ';
  }), cleaned);
  for (const [, m, y] of rest.matchAll(new RegExp(String.raw`(?<!\d)(\d{1,2})${SEP}(\d{4})(?!\d)`, 'g'))) {
    add(Number(y), Number(m), new Date(Date.UTC(Number(y), Number(m), 0)).getUTCDate());
  }
  const dates = [...found].sort();
  return { dates, best: dates.find(d => d >= todayIso) ?? dates.at(-1) ?? null };
}
