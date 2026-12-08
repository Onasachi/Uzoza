import { isHex, u8aToHex, stringToU8a } from '@polkadot/util';
import { blake2AsHex } from '@polkadot/util-crypto';
import type { Hex } from './address.js';

/**
 * A `call_ref` ties a payment to one API call. It is 32 bytes, and each
 * one can be used once per vault (or per payer, for `payDirect`), so a
 * retried request can never be paid twice.
 */
export type CallRef = Hex;

/**
 * Builds a `call_ref`:
 * - a 32-byte hex string is used as it is;
 * - any other text (a request id, an invoice number) or bytes are hashed
 *   with blake2-256, so the same input always gives the same `call_ref`.
 */
export function callRef(input: string | Uint8Array): CallRef {
  if (typeof input === 'string' && isHex(input) && input.length === 66) {
    return input.toLowerCase() as CallRef;
  }
  const bytes = typeof input === 'string' ? stringToU8a(input) : input;
  return blake2AsHex(bytes, 256) as CallRef;
}

/** A fresh random `call_ref`, for payments with no natural request id. */
export function randomCallRef(): CallRef {
  const bytes = new Uint8Array(32);
  globalThis.crypto.getRandomValues(bytes);
  return u8aToHex(bytes) as CallRef;
}
