/** 1 VARA in the chain's smallest unit (12 decimals). */
export const VARA = 1_000_000_000_000n;

/** VARA has 12 decimal places. */
export const VARA_DECIMALS = 12;

/**
 * Converts a VARA amount written as text or a number ("1.5", 2) into the
 * smallest unit. Rejects negative numbers, more than 12 decimals, and
 * anything that is not a plain decimal.
 */
export function parseVara(amount: string | number): bigint {
  const text = typeof amount === 'number' ? numberToPlain(amount) : amount.trim();
  const match = /^(\d+)(?:\.(\d*))?$/.exec(text);
  if (!match) throw new Error(`Not a VARA amount: "${amount}"`);
  const whole = match[1]!;
  const frac = match[2] ?? '';
  if (frac.length > VARA_DECIMALS) {
    throw new Error(`VARA has at most ${VARA_DECIMALS} decimals: "${amount}"`);
  }
  return BigInt(whole) * VARA + BigInt(frac.padEnd(VARA_DECIMALS, '0') || '0');
}

/**
 * Formats a smallest-unit amount as VARA text, without trailing zeros:
 * `formatVara(1_500_000_000_000n)` is `"1.5"`.
 */
export function formatVara(value: bigint): string {
  const negative = value < 0n;
  const abs = negative ? -value : value;
  const whole = abs / VARA;
  const frac = (abs % VARA).toString().padStart(VARA_DECIMALS, '0').replace(/0+$/, '');
  return `${negative ? '-' : ''}${whole}${frac ? `.${frac}` : ''}`;
}

function numberToPlain(n: number): string {
  if (!Number.isFinite(n) || n < 0) throw new Error(`Not a VARA amount: ${n}`);
  // Avoid exponent notation for small or large numbers.
  return n.toLocaleString('en-US', { useGrouping: false, maximumFractionDigits: VARA_DECIMALS });
}
