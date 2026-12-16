import type { ServiceToken } from '../data/service-tokens-api';

export const HERMES_APP_DAYS = 90;

/** What the app's Gateway field takes: this site's address and the Hermes path, no trailing slash. */
export function hermesGateway(origin: string): string {
  return `${origin.replace(/\/+$/, '')}/app/hermes`;
}

export function isHermesAppToken(token: Pick<ServiceToken, 'scopes'>): boolean {
  return token.scopes.includes('workspace:hermes');
}

/** `hermes-app`, then `hermes-app-2`, …: the first label no token has yet. */
export function nextHermesAppLabel(existing: readonly string[]): string {
  let label = 'hermes-app';
  for (let n = 2; existing.includes(label); n += 1) label = `hermes-app-${n}`;
  return label;
}
