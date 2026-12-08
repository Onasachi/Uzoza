import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { InterfaceId, SailsMessageHeader } from 'sails-js/parser';
import { RAIL_ERRORS, UzozaError, decodeRailError } from '../../src/index.js';
import { errorFromReply } from '../../src/errors.js';

const IDL = readFileSync(new URL('../../src/generated/uzoza_rail.idl', import.meta.url), 'utf8');

// Reply codes, as gear-core encodes them (4 bytes).
const SUCCESS = new Uint8Array([0, 0, 0, 0]);
const USERSPACE_PANIC = new Uint8Array([1, 0, 3, 0]);
const RAN_OUT_OF_GAS = new Uint8Array([1, 0, 0, 0]);

function errorPayload(index: number): Uint8Array {
  // The Pay service's interface id, entry 1 (pay), route 3.
  const header = SailsMessageHeader.v1(InterfaceId.from('0xcde1e474216028d6'), 1, 3).toBytes();
  return new Uint8Array([...header, index]);
}

describe('RAIL_ERRORS', () => {
  it('matches the IDL enum, in order', () => {
    const body = /enum RailError \{([\s\S]*?)\n\s*\}/.exec(IDL)![1]!;
    const names = body
      .split('\n')
      .map((l) => l.trim())
      .filter((l) => l && !l.startsWith('///'))
      .map((l) => l.replace(/,$/, ''));
    expect(Object.keys(RAIL_ERRORS)).toEqual(names);
  });
});

describe('decodeRailError', () => {
  it('reads the variant after the Sails header', () => {
    const codes = Object.keys(RAIL_ERRORS);
    codes.forEach((code, i) => expect(decodeRailError(errorPayload(i))).toBe(code));
  });

  it('returns null for anything else', () => {
    expect(decodeRailError(new Uint8Array([1, 2, 3]))).toBeNull();
    expect(decodeRailError(errorPayload(250))).toBeNull();
    expect(decodeRailError(new TextEncoder().encode('panicked with a message'))).toBeNull();
  });
});

describe('errorFromReply', () => {
  it('is null on success', () => {
    expect(errorFromReply(SUCCESS, new Uint8Array(), undefined, true)).toBeNull();
  });

  it('turns a rail panic into a typed error', () => {
    const i = Object.keys(RAIL_ERRORS).indexOf('InsufficientBalance');
    const err = errorFromReply(USERSPACE_PANIC, errorPayload(i), undefined, true)!;
    expect(err).toBeInstanceOf(UzozaError);
    expect(err.code).toBe('InsufficientBalance');
    expect(err.isRailError).toBe(true);
    expect(err.beforeSending).toBe(true);
    expect(err.message).toContain('free balance');
  });

  it('keeps a text panic readable', () => {
    const err = errorFromReply(USERSPACE_PANIC, new TextEncoder().encode('boom'), undefined, false)!;
    expect(err.code).toBe('Panic');
    expect(err.message).toBe('Panic: boom');
    expect(err.isRailError).toBe(false);
  });

  it('reports runtime failures', () => {
    const err = errorFromReply(RAN_OUT_OF_GAS, new Uint8Array(), undefined, false)!;
    expect(err.code).toBe('Execution');
    expect(err.message.toLowerCase()).toContain('gas');
  });
});
