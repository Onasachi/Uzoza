import { TypeRegistry } from '@polkadot/types';
import { u8aConcat, u8aToHex } from '@polkadot/util';
import type { Hex } from './address.js';

/**
 * Stablecoins the UZOZA rail accepts on Vara mainnet. Both are bridged
 * through the official Vara Bridge and run the same token code. Always
 * check `rail.config().tokens` for what a given deployment accepts.
 */
export const TOKENS = {
  mainnet: {
    WUSDT: {
      address: '0x4255ff4a87a4c13dc39f74ace8c4948bbef2f75fb639d66639a1cfcc99e6243e' as Hex,
      symbol: 'WUSDT',
      decimals: 6,
    },
    WUSDC: {
      address: '0xd1de816d7dce6439504552686ab333e5b7302b1549763656b30af1f8a5871b6a' as Hex,
      symbol: 'WUSDC',
      decimals: 6,
    },
  },
} as const;

const registry = new TypeRegistry();

/**
 * Encodes a call to a bridged VFT token. These are Sails v1 programs: the
 * service and method names come first, as SCALE strings, then the
 * arguments.
 */
export function encodeVftCall(service: string, method: string, ...args: Uint8Array[]): Hex {
  return u8aToHex(
    u8aConcat(registry.createType('String', service).toU8a(), registry.createType('String', method).toU8a(), ...args),
  ) as Hex;
}

/** SCALE `U256`, little-endian, 32 bytes. */
export function u256(value: bigint): Uint8Array {
  return registry.createType('U256', value).toU8a();
}

/**
 * Reads a reply to `service/method`: checks the two echoed names and returns
 * the bytes after them. Returns `null` if the names do not match.
 */
export function vftReplyBody(service: string, method: string, reply: Uint8Array): Uint8Array | null {
  let offset = 0;
  for (const expected of [service, method]) {
    const len = registry.createType('Compact<u32>', reply.subarray(offset));
    const start = offset + len.encodedLength;
    const end = start + len.toNumber();
    if (end > reply.length) return null;
    if (new TextDecoder().decode(reply.subarray(start, end)) !== expected) return null;
    offset = end;
  }
  return reply.subarray(offset);
}

export function decodeBool(body: Uint8Array): boolean {
  if (body.length !== 1 || body[0]! > 1) throw new Error('Not a bool reply');
  return body[0] === 1;
}

export function decodeU256(body: Uint8Array): bigint {
  if (body.length !== 32) throw new Error('Not a U256 reply');
  return registry.createType('U256', body).toBigInt();
}
