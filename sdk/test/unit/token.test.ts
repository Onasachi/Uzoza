import { describe, expect, it } from 'vitest';
import { hexToU8a, u8aConcat, stringToU8a } from '@polkadot/util';
import { TOKENS, encodeVftCall } from '../../src/index.js';
import { decodeBool, decodeU256, u256, vftReplyBody } from '../../src/token.js';

const scaleStr = (s: string) => u8aConcat(new Uint8Array([s.length << 2]), stringToU8a(s));

describe('Sails v1 token encoding', () => {
  it('matches the rail program (app/src/token.rs) byte for byte', () => {
    const to = new Uint8Array(32).fill(7);
    const p = hexToU8a(encodeVftCall('Vft', 'Transfer', to, u256(5n)));
    expect(Array.from(p.subarray(0, 4))).toEqual([3 << 2, 86, 102, 116]); // "Vft"
    expect(p[4]).toBe(8 << 2);
    expect(new TextDecoder().decode(p.subarray(5, 13))).toBe('Transfer');
    expect(Array.from(p.subarray(13, 45))).toEqual(Array(32).fill(7));
    expect(p[45]).toBe(5);
    expect(p.subarray(46).every((b) => b === 0)).toBe(true);
    expect(p.length).toBe(77);
  });

  it('reads replies strictly', () => {
    const reply = (s: string, m: string, ...body: number[]) => u8aConcat(scaleStr(s), scaleStr(m), new Uint8Array(body));
    expect(decodeBool(vftReplyBody('Vft', 'Approve', reply('Vft', 'Approve', 1))!)).toBe(true);
    expect(decodeBool(vftReplyBody('Vft', 'Approve', reply('Vft', 'Approve', 0))!)).toBe(false);
    expect(vftReplyBody('Vft', 'Approve', reply('Vft', 'Transfer', 1))).toBeNull();
    expect(vftReplyBody('Vft', 'Approve', reply('Other', 'Approve', 1))).toBeNull();
    expect(vftReplyBody('Vft', 'Approve', new Uint8Array([40]))).toBeNull();
    expect(() => decodeBool(new Uint8Array([2]))).toThrow();
    const amount = 123_456_789n;
    const body = vftReplyBody('Vft', 'BalanceOf', u8aConcat(scaleStr('Vft'), scaleStr('BalanceOf'), u256(amount)))!;
    expect(decodeU256(body)).toBe(amount);
  });

  it('lists the mainnet stablecoins', () => {
    expect(TOKENS.mainnet.WUSDT.decimals).toBe(6);
    expect(TOKENS.mainnet.WUSDT.address).toMatch(/^0x4255ff4a/);
    expect(TOKENS.mainnet.WUSDC.address).toMatch(/^0xd1de816d/);
  });
});
