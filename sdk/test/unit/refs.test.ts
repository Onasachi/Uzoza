import { describe, expect, it } from 'vitest';
import { callRef, randomCallRef, sameActor, toActorId } from '../../src/index.js';

// Well-known dev account //Alice.
const ALICE_SS58 = '5GrwvaEF5zXb26Fz9rcQpDWS57CtERHpNehXCPcNoHGKutQY';
const ALICE_HEX = '0xd43593c715fdd31c61141abd04a99fd6822c8558854ccde39a5684e7a56da27d';

describe('callRef', () => {
  it('hashes text deterministically', () => {
    const a = callRef('invoice-42');
    expect(a).toMatch(/^0x[0-9a-f]{64}$/);
    expect(callRef('invoice-42')).toBe(a);
    expect(callRef('invoice-43')).not.toBe(a);
    expect(callRef(new TextEncoder().encode('invoice-42'))).toBe(a);
  });

  it('keeps a 32-byte hex as it is', () => {
    const h = `0x${'AB'.repeat(32)}`;
    expect(callRef(h)).toBe(h.toLowerCase());
  });

  it('makes random refs', () => {
    const a = randomCallRef();
    expect(a).toMatch(/^0x[0-9a-f]{64}$/);
    expect(randomCallRef()).not.toBe(a);
  });
});

describe('toActorId', () => {
  it('accepts SS58 and hex', () => {
    expect(toActorId(ALICE_SS58)).toBe(ALICE_HEX);
    expect(toActorId(ALICE_HEX.toUpperCase().replace('0X', '0x'))).toBe(ALICE_HEX);
    expect(sameActor(ALICE_SS58, ALICE_HEX)).toBe(true);
  });

  it('rejects anything else', () => {
    expect(() => toActorId('0x1234')).toThrow();
    expect(() => toActorId('not-an-address')).toThrow();
  });
});
