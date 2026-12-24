// The Diary's shape: the moon as it really is at a moment, and almost nothing else. Pure: a time and a hemisphere in, grains out. It never moves, and of the Diary it
// knows nothing at all. Calculated here, nothing is asked of anybody: Jean Meeus, Astronomical Algorithms, 2nd edition, chapters 22, 25, 47, 48 and 53, the largest
// terms only (the moon's place to about 0.02 degrees, so a full moon to a few minutes).
import { clamp, mix, type Grains, type Page } from '../dust-world';
import { disc, handful, numbers } from './dots';

const RAD = Math.PI / 180;
const sin = (d: number) => Math.sin(d * RAD), cos = (d: number) => Math.cos(d * RAD);
const round = (d: number) => ((d % 360) + 360) % 360;

/** Table 47.A and 47.B: how often D, M, M' and F, and how much, in millionths of a degree. */
type Term = readonly [d: number, m: number, moon: number, f: number, much: number];
const LONG: readonly Term[] = [
  [0, 0, 1, 0, 6288774], [2, 0, -1, 0, 1274027], [2, 0, 0, 0, 658314], [0, 0, 2, 0, 213618], [0, 1, 0, 0, -185116], [0, 0, 0, 2, -114332], [2, 0, -2, 0, 58793], [2, -1, -1, 0, 57066],
  [2, 0, 1, 0, 53322], [2, -1, 0, 0, 45758], [0, 1, -1, 0, -40923], [1, 0, 0, 0, -34720], [0, 1, 1, 0, -30383], [2, 0, 0, -2, 15327], [0, 0, 1, 2, -12528], [0, 0, 1, -2, 10980],
  [4, 0, -1, 0, 10675], [0, 0, 3, 0, 10034], [4, 0, -2, 0, 8548], [2, 1, -1, 0, -7888], [2, 1, 0, 0, -6766], [1, 0, -1, 0, -5163], [1, 1, 0, 0, 4987], [2, -1, 1, 0, 4036],
];
const WIDE: readonly Term[] = [
  [0, 0, 0, 1, 5128122], [0, 0, 1, 1, 280602], [0, 0, 1, -1, 277693], [2, 0, 0, -1, 173237], [2, 0, -1, 1, 55413], [2, 0, -1, -1, 46271], [2, 0, 0, 1, 32573], [0, 0, 2, 1, 17198],
  [2, 0, 1, -1, 9266], [0, 0, 2, -1, 8822], [2, -1, 0, -1, 8216], [2, 0, -2, -1, 4324], [2, 0, 1, 1, 4200],
];

export interface Moon {
  /** How far it is ahead of the sun, in degrees along the sun's path: 0 new, 90 first quarter, 180 full, 270 last quarter. */
  ahead: number;
  /** The angle at the moon between sun and earth, in degrees: 0 full, 180 new. */
  phase: number;
  /** How much of its face is lit, 0 to 1. */
  lit: number;
  /** Where the middle of the bright edge is, and where the moon's own north is: degrees from the sky's north, turning by way of east (to the left, seen from the north). */
  edge: number; north: number;
}

/** The moon at a moment (milliseconds since 1970, as Date gives them). */
export function moonAt(ms: number): Moon {
  // Clocks run a little over a minute behind the even time the formulas count in (71 s in the 2020s).
  const t = ((ms + 71_000) / 86_400_000 - 10957.5) / 36525;
  const D = 297.8501921 + 445267.1114034 * t - 0.0018819 * t * t, M = 357.5291092 + 35999.0502909 * t, N = 134.9633964 + 477198.8675055 * t + 0.0087414 * t * t;
  const F = 93.272095 + 483202.0175233 * t - 0.0036539 * t * t, earth = 1 - 0.002516 * t;
  const sum = (terms: readonly Term[], wave: (d: number) => number) => terms.reduce((s, [d, m, n, f, much]) => s + much * (m ? earth : 1) * wave(d * D + m * M + n * N + f * F), 0) / 1e6;
  const long = 218.3164477 + 481267.88123421 * t - 0.0015786 * t * t + sum(LONG, sin), wide = sum(WIDE, sin);
  // The sun, with the 20 seconds of arc its light is late.
  const sun = 280.46646 + 36000.76983 * t + (1.914602 - 0.004817 * t) * sin(M) + 0.019993 * sin(2 * M) - 0.00569;
  const tilt = 23.439291 - 0.0130042 * t;
  const toSky = (l: number, b: number) => ({ a: Math.atan2(sin(l) * cos(tilt) - Math.tan(b * RAD) * sin(tilt), cos(l)) / RAD, d: Math.asin(sin(b) * cos(tilt) + cos(b) * sin(tilt) * sin(l)) / RAD });
  const here = toSky(long, wide);
  /** The way to another place in the sky as it leaves the moon (48.5). */
  const towards = (l: number, b: number) => { const p = toSky(l, b), a = p.a - here.a; return round(Math.atan2(cos(p.d) * sin(a), sin(p.d) * cos(here.d) - cos(p.d) * sin(here.d) * cos(a)) / RAD); };
  const apart = Math.acos(cos(wide) * cos(long - sun)) / RAD;
  // The sun is 389 times as far away as the moon.
  const phase = Math.atan2(389 * sin(apart), 1 - 389 * cos(apart)) / RAD;
  // The moon's axis leans 1.54 degrees, towards 90 degrees past the place where its path climbs through the sun's.
  const node = 125.0445479 - 1934.1362891 * t;
  return { ahead: round(long - sun), phase, lit: (1 + cos(phase)) / 2, edge: towards(sun, 0), north: towards(node + 90, 90 - 1.54242) };
}

const SOUTH = new RegExp(`^(${[
  'Antarctica/.+', 'Australia/.+', 'Brazil/.+', 'Chile/.+', 'NZ(-CHAT)?',
  'Africa/(Blantyre|Brazzaville|Bujumbura|Dar_es_Salaam|Gaborone|Harare|Johannesburg|Kigali|Kinshasa|Luanda|Lubumbashi|Lusaka|Maputo|Maseru|Mbabane|Nairobi|Windhoek)',
  'America/(Araguaina|Argentina/.+|Asuncion|Bahia|Belem|Buenos_Aires|Campo_Grande|Catamarca|Cordoba|Coyhaique|Cuiaba|Eirunepe|Fortaleza|Guayaquil|Jujuy|La_Paz|Lima|Maceio|Manaus|Mendoza|Montevideo|Noronha|Porto_Acre|Porto_Velho|Punta_Arenas|Recife|Rio_Branco|Rosario|Santarem|Santiago|Sao_Paulo)',
  'Asia/(Dili|Jakarta|Jayapura|Makassar|Pontianak|Ujung_Pandang)', 'Atlantic/(Ascension|South_Georgia|St_Helena|Stanley)',
  'Indian/(Antananarivo|Chagos|Christmas|Cocos|Comoro|Kerguelen|Mahe|Mauritius|Mayotte|Reunion)',
  'Pacific/(Apia|Auckland|Bougainville|Chatham|Easter|Efate|Enderbury|Fakaofo|Fiji|Funafuti|Galapagos|Gambier|Guadalcanal|Kanton|Marquesas|Nauru|Niue|Norfolk|Noumea|Pago_Pago|Pitcairn|Port_Moresby|Rarotonga|Samoa|Tahiti|Tongatapu|Wallis)', 'US/Samoa',
].join('|')})$`);
/** Whether a time zone (Intl's name for it) lies south of the equator. Nobody is asked where they are; a zone that says nothing counts as northern. */
export const isSouthern = (zone: string | undefined) => SOUTH.test(zone ?? '');

const FACE = 0, LOOSE = 1;
const MOST = { face: 4000, loose: 12 };
let made: Grains | null = null;
/** The same dots by night and by day, all over its face; the light decides which are seen. */
export function moonGrains(): Grains {
  if (made) return made;
  const rnd = numbers(25), { g, add } = handful(MOST.face + MOST.loose, rnd);
  // `light` is how much light a dot needs before it is seen, so the edge of the shadow thins out instead of ending.
  for (const [x, y] of disc(MOST.face, rnd)) add(FACE, x, y, rnd.next(), 0.7, 0.1);
  for (let k = 0; k < MOST.loose; k += 1) add(LOOSE, rnd.next(), rnd.next(), 0.3, 0.7, 0.1);
  made = g;
  return g;
}

export interface MoonSky {
  page: Page; day: boolean; r: number; x: number; y: number; dots: number;
  /** Where the sun stands, seen from the moon: right, down, towards us. */
  sun: readonly [number, number, number];
  /** The moon's own north on the page: right, down. */
  up: readonly [number, number];
  /** How bright a lit grain is. A thin moon has few of them, so each gives a little more. */
  bright: number;
  /** The earth's light on its dark side: strongest around new moon, as it really is. */
  ash: number;
}
/** The moon as it stands when it is highest in the sky, the one position that needs no place on earth: north up from the northern half, south up from the southern. */
export function moonSky(page: Page, moon: Moon, south: boolean, day: boolean): MoonSky {
  const wide = clamp((page.width - 393) / 607), room = Math.max(0, page.foot - page.top), r = Math.min(mix(31, 42, wide), room * 0.1), way = south ? 1 : -1;
  return {
    page, day, r, x: page.width * mix(0.768, 0.86, wide), y: page.top + room * 0.76, dots: Math.min(MOST.face, Math.round(2100 * (r / 31) ** 2)),
    sun: [way * sin(moon.edge) * sin(moon.phase), way * cos(moon.edge) * sin(moon.phase), cos(moon.phase)], up: [way * sin(moon.north), way * cos(moon.north)], bright: day ? 0.42 + 0.16 * (1 - moon.lit) : 0.43 + 0.2 * (1 - moon.lit), ash: (day ? 0.085 : 0.07) * (1 - moon.lit),
  };
}

/** The dark seas, up and to the left of the middle: one soft, lopsided patch that thins out to one side. Never two: two dark spots are eyes. */
const sea = (x: number, y: number) => { const u = x * 0.82 + y * 0.57 + 0.3, v = -x * 0.57 + y * 0.82 + 0.12 + 0.35 * u * u; return 0.86 * Math.exp(-((u / 0.62) ** 2) - (v / 0.34) ** 2); };

/** Where grain `i` lies, and how bright: written to `out` as x, y, light. By day the lit part is drawn in ink, and the seas darker. */
export function moonPlace(g: Grains, i: number, s: MoonSky, out: Float32Array): void {
  const a = g.a[i]!, b = g.b[i]!, needs = g.light[i]!;
  if (g.kind[i] === LOOSE) { out[0] = s.page.width * (0.08 + 0.84 * a); out[1] = s.y + s.r * (b * 6.5 - 4.8); out[2] = needs; return; }
  out[0] = s.x + a * s.r; out[1] = s.y + b * s.r; out[2] = 0;
  if (i >= s.dots) return;
  const falls = a * s.sun[0] + b * s.sun[1] + Math.sqrt(Math.max(0, 1 - a * a - b * b)) * s.sun[2];
  const [ux, uy] = s.up, dark = sea(b * ux - a * uy, -(a * ux + b * uy));
  const seen = (falls > 0 ? falls ** 0.22 : 0) * (s.day ? Math.min(1, 0.42 + 0.8 * dark + 0.5 * (a * a + b * b) ** 2) : 1 - dark);
  out[2] = needs < seen ? (s.day ? s.bright : s.bright - 0.16 * dark) : falls <= 0 && needs < 0.5 ? s.ash : 0;
}
