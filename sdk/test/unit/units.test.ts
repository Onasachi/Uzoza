import { describe, expect, it } from 'vitest';
import { VARA, formatVara, parseVara } from '../../src/index.js';

describe('parseVara', () => {
  it('reads whole and fractional amounts', () => {
    expect(parseVara('1')).toBe(VARA);
    expect(parseVara('1.5')).toBe(1_500_000_000_000n);
    expect(parseVara('0.000000000001')).toBe(1n);
    expect(parseVara(' 42 ')).toBe(42n * VARA);
    expect(parseVara(2.25)).toBe(2_250_000_000_000n);
    expect(parseVara('10.')).toBe(10n * VARA);
  });

  it('rejects bad input', () => {
    for (const bad of ['', '-1', '1e3', 'abc', '1.2.3', '0.0000000000001', ' . ']) {
      expect(() => parseVara(bad), bad).toThrow();
    }
    expect(() => parseVara(-1)).toThrow();
    expect(() => parseVara(Number.NaN)).toThrow();
  });
});

describe('formatVara', () => {
  it('drops trailing zeros', () => {
    expect(formatVara(VARA)).toBe('1');
    expect(formatVara(1_500_000_000_000n)).toBe('1.5');
    expect(formatVara(1n)).toBe('0.000000000001');
    expect(formatVara(0n)).toBe('0');
    expect(formatVara(-VARA / 2n)).toBe('-0.5');
  });

  it('round-trips', () => {
    for (const v of [0n, 1n, VARA, 123_456_789_012_345n, 2n ** 127n]) {
      expect(parseVara(formatVara(v))).toBe(v);
    }
  });
});

import { formatUnits, parseUnits } from '../../src/index.js';

describe('parseUnits and formatUnits', () => {
  it('handle 6-decimal stablecoins', () => {
    expect(parseUnits('1', 6)).toBe(1_000_000n);
    expect(parseUnits('0.000001', 6)).toBe(1n);
    expect(parseUnits(0.01, 6)).toBe(10_000n);
    expect(() => parseUnits('0.0000001', 6)).toThrow();
    expect(formatUnits(1_500_000n, 6)).toBe('1.5');
    expect(formatUnits(1n, 6)).toBe('0.000001');
    expect(formatUnits(7n, 0)).toBe('7');
  });
});
