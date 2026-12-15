import { useMemo } from 'react';
import { encodeQr, qrPath } from '../lib/qr';

/** A QR code drawn in the page from `value`: nothing is sent anywhere to make it. Dark modules on a white card (a quiet
 *  zone of four modules) so a phone's camera reads it in either theme. Renders nothing when `value` does not fit. */
export function QrCode({ value, label, className }: { value: string; label: string; className?: string }) {
  const drawn = useMemo(() => {
    try { return qrPath(encodeQr(value)); } catch { return null; }
  }, [value]);
  if (!drawn) return null;
  return (
    <svg role="img" aria-label={label} data-qr="" viewBox={`0 0 ${drawn.size} ${drawn.size}`} shapeRendering="crispEdges" className={className}>
      <rect width={drawn.size} height={drawn.size} className="fill-white" />
      <path d={drawn.d} className="fill-black" />
    </svg>
  );
}
