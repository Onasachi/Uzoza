/** 1 VARA in the chain's smallest unit (12 decimals). */
export const VARA = 1_000_000_000_000n;

/** VARA has 12 decimal places. */
export const VARA_DECIMALS = 12;

/**
 * Converts an amount written as text or a number ("1.5", 2) into the
 * smallest unit of an asset with `decimals` decimal places. Rejects
 * negative numbers, too many decimals, and anything that is not a plain
 * decimal.
 */
export function parseUnits(amount: string | number, decimals: number): bigint {
  if (!Number.isInteger(decimals) || decimals < 0 || decimals > 36) throw new Error(`Bad decimals: ${decimals}`);
  const text = typeof amount === 'number' ? numberToPlain(amount, decimals) : amount.trim();
  const match = /^(\d+)(?:\.(\d*))?$/.exec(text);
  if (!match) throw new Error(`Not an amount: "${amount}"`);
  const whole = match[1]!;
  const frac = match[2] ?? '';
  if (frac.length > decimals) {
    throw new Error(`At most ${decimals} decimals: "${amount}"`);
  }
  return BigInt(whole) * 10n ** BigInt(decimals) + BigInt(frac.padEnd(decimals, '0') || '0');
}

/**
 * Formats a smallest-unit amount with `decimals` decimal places, without
 * trailing zeros: `formatUnits(1_500_000n, 6)` is `"1.5"`.
 */
export function formatUnits(value: bigint, decimals: number): string {
  const one = 10n ** BigInt(decimals);
  const negative = value < 0n;
  const abs = negative ? -value : value;
  const whole = abs / one;
  const frac = decimals === 0 ? '' : (abs % one).toString().padStart(decimals, '0').replace(/0+$/, '');
  return `${negative ? '-' : ''}${whole}${frac ? `.${frac}` : ''}`;
}

/** `parseUnits` for VARA (12 decimals). */
export function parseVara(amount: string | number): bigint {
  return parseUnits(amount, VARA_DECIMALS);
}

/** `formatUnits` for VARA: `formatVara(1_500_000_000_000n)` is `"1.5"`. */
export function formatVara(value: bigint): string {
  return formatUnits(value, VARA_DECIMALS);
}

function numberToPlain(n: number, decimals: number): string {
  if (!Number.isFinite(n) || n < 0) throw new Error(`Not an amount: ${n}`);
  // Avoid exponent notation for small or large numbers.
  return n.toLocaleString('en-US', { useGrouping: false, maximumFractionDigits: Math.min(decimals, 20) });
}
