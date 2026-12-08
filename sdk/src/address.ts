import { u8aToHex, isHex } from '@polkadot/util';
import { decodeAddress } from '@polkadot/util-crypto';

export type Hex = `0x${string}`;

/** An account or program on Vara: SS58 text (kG…) or 32-byte hex. */
export type Address = string;

/**
 * Normalizes an SS58 or hex address into the 32-byte hex form the program
 * uses. Throws on anything else.
 */
export function toActorId(address: Address): Hex {
  if (isHex(address)) {
    if (address.length !== 66) throw new Error(`Address must be 32 bytes: ${address}`);
    return address.toLowerCase() as Hex;
  }
  try {
    return u8aToHex(decodeAddress(address)) as Hex;
  } catch {
    throw new Error(`Not a Vara address: ${address}`);
  }
}

/** True when two addresses, in any format, are the same account. */
export function sameActor(a: Address, b: Address): boolean {
  return toActorId(a) === toActorId(b);
}
