// Pure activity aggregation for loaded agent feed items and runs.
// Aggregate counts and local civil date cells only — never accepts or stores titles, prompts, or identity.

export interface ActivityDayCell {
  day: string;
  count: number;
  level: 0 | 1 | 2 | 3 | 4;
}

export interface ActivitySummary {
  weeks: number;
  days: ActivityDayCell[];
  totalEvents: number;
  activeDays: number;
  currentStreak: number;
  longestStreak: number;
  peakDay: { day: string; count: number } | null;
}

function localDayKey(ms: number): string {
  const d = new Date(ms);
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, '0');
  const day = String(d.getDate()).padStart(2, '0');
  return `${y}-${m}-${day}`;
}

export function buildActivitySummary(
  timestamps: readonly number[],
  nowMs = Date.now(),
  weeks = 12,
): ActivitySummary {
  const safeWeeks = Math.max(1, Math.min(52, Math.floor(weeks)));
  const totalDays = safeWeeks * 7;
  const counts = new Map<string, number>();

  for (const ts of timestamps) {
    if (typeof ts !== 'number' || !Number.isFinite(ts) || ts <= 0) continue;
    const key = localDayKey(ts);
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }

  const today = new Date(nowMs);
  today.setHours(12, 0, 0, 0);
  const rawDays: { day: string; count: number }[] = [];
  for (let i = totalDays - 1; i >= 0; i--) {
    const d = new Date(today.getTime() - i * 86_400_000);
    const key = localDayKey(d.getTime());
    rawDays.push({ day: key, count: counts.get(key) ?? 0 });
  }

  let totalEvents = 0;
  let activeDays = 0;
  let maxCount = 0;
  let peakDay: { day: string; count: number } | null = null;
  for (const row of rawDays) {
    totalEvents += row.count;
    if (row.count > 0) activeDays++;
    if (row.count > maxCount) {
      maxCount = row.count;
      peakDay = { day: row.day, count: row.count };
    }
  }

  let currentStreak = 0;
  const todayKey = rawDays[rawDays.length - 1]?.day;
  for (let i = rawDays.length - 1; i >= 0; i--) {
    if (rawDays[i].count > 0) currentStreak++;
    else if (rawDays[i].day !== todayKey) break;
  }

  let longestStreak = 0;
  let run = 0;
  for (const row of rawDays) {
    run = row.count > 0 ? run + 1 : 0;
    if (run > longestStreak) longestStreak = run;
  }

  const days: ActivityDayCell[] = rawDays.map((row) => {
    const level: 0 | 1 | 2 | 3 | 4 =
      row.count <= 0 || maxCount <= 0
        ? 0
        : (Math.min(4, Math.max(1, Math.ceil((row.count / maxCount) * 4))) as 1 | 2 | 3 | 4);
    return { day: row.day, count: row.count, level };
  });

  return { weeks: safeWeeks, days, totalEvents, activeDays, currentStreak, longestStreak, peakDay };
}
