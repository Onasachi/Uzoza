import { UzozaError } from './errors.js';
import { type Hex, toActorId } from './address.js';

const U128_MAX = (1n << 128n) - 1n;
const U32_MAX = 2 ** 32 - 1;

function invalid(message: string): never {
  throw new UzozaError('InvalidInput', message, true);
}

/** An amount in the smallest unit: a bigint from 0 to 2^128 - 1. */
export function amount(name: string, v: unknown): bigint {
  if (typeof v !== 'bigint') invalid(`${name} must be a bigint in the smallest unit (use parseVara), got ${typeof v}`);
  if (v < 0n || v > U128_MAX) invalid(`${name} is out of range: ${v}`);
  return v;
}

/** A vault or tab id: a non-negative safe integer. */
export function id(name: string, v: unknown): number {
  if (typeof v !== 'number' || !Number.isSafeInteger(v) || v < 0) invalid(`${name} must be a non-negative integer, got ${String(v)}`);
  return v;
}

/** A block number or count: an integer from 0 to 2^32 - 1. */
export function u32(name: string, v: unknown): number {
  if (typeof v !== 'number' || !Number.isInteger(v) || v < 0 || v > U32_MAX) invalid(`${name} must be a block number (0 to ${U32_MAX}), got ${String(v)}`);
  return v;
}

/** A `call_ref`: 32 bytes as 0x-prefixed hex. Use `callRef()` to make one. */
export function ref(name: string, v: unknown): Hex {
  if (typeof v !== 'string' || !/^0x[0-9a-fA-F]{64}$/.test(v)) invalid(`${name} must be 32 bytes of hex (use callRef()), got ${String(v)}`);
  return v.toLowerCase() as Hex;
}

/** An SS58 or hex address. */
export function address(name: string, v: unknown): Hex {
  if (typeof v !== 'string') invalid(`${name} must be an address, got ${typeof v}`);
  try {
    return toActorId(v);
  } catch {
    return invalid(`${name} is not a Vara address: ${v}`);
  }
}

/** A signer: a keyring pair or `{ address, signer }`. */
export function signer(v: unknown): Hex {
  const a = (v as { address?: unknown } | null)?.address;
  if (!v || typeof v !== 'object' || typeof a !== 'string') invalid('signer must be a keyring pair or { address, signer }');
  return address('signer address', a);
}

/** An asset: `'VARA'` or a token program id (SS58 or hex). */
export function asset(name: string, v: unknown): 'VARA' | Hex {
  if (v === 'VARA') return 'VARA';
  if (typeof v !== 'string') invalid(`${name} must be 'VARA' or a token program id, got ${typeof v}`);
  return address(name, v);
}
