import { expect } from 'vitest';
import type { GearApi } from '@gear-js/api';
import type { SubmittableExtrinsic } from '@polkadot/api/types';
import type { Signer as InjectedSigner, SignerPayloadJSON } from '@polkadot/types/types';
import type { IKeyringPair } from '@polkadot/types/types';
import { compactToU8a, hexToU8a, u8aConcat, u8aToHex } from '@polkadot/util';
import { UzozaError, encodeVftCall, toActorId } from '../../src/index.js';
import { u256 } from '../../src/token.js';

/** Expects the SDK to refuse the call in its dry run, with nothing signed. */
export async function expectRefused(p: Promise<unknown>, code: string): Promise<UzozaError> {
  const err = await p.then(
    () => null,
    (e: unknown) => e,
  );
  expect(err, `expected ${code}`).toBeInstanceOf(UzozaError);
  expect((err as UzozaError).code).toBe(code);
  expect((err as UzozaError).beforeSending).toBe(true);
  return err as UzozaError;
}

/** Signs and submits an extrinsic, resolving with its events once in a block. */
export function submit(api: GearApi, tx: SubmittableExtrinsic<'promise'>, signer: IKeyringPair) {
  return new Promise<any[]>((resolve, reject) => {
    tx.signAndSend(signer, ({ status, events, dispatchError }) => {
      if (dispatchError) {
        reject(new Error(dispatchError.toString()));
      } else if (status.isInBlock) {
        resolve(events);
      }
    }).catch(reject);
  });
}

export async function freeBalance(api: GearApi, who: string): Promise<bigint> {
  return (await api.balance.findOut(toActorId(who))).toBigInt();
}

export async function nonce(api: GearApi, who: string): Promise<number> {
  const info: any = await api.query.system.account(toActorId(who));
  return info.nonce.toNumber();
}

export async function bestBlock(api: GearApi): Promise<number> {
  const header = await api.rpc.chain.getHeader();
  return header.number.toNumber();
}

/** Resolves once the chain's best block is at least `n`. */
export async function waitForBlock(api: GearApi, n: number): Promise<void> {
  if ((await bestBlock(api)) >= n) return;
  await new Promise<void>((resolve) => {
    let unsub: (() => void) | undefined;
    api.rpc.chain
      .subscribeNewHeads((h: any) => {
        if (h.number.toNumber() >= n) {
          unsub?.();
          resolve();
        }
      })
      .then((u: () => void) => {
        unsub = u;
      });
  });
}

/** Polls `check` once per block until it is true, or fails after `blocks` blocks. */
export async function eventually(api: GearApi, check: () => Promise<boolean>, blocks = 10): Promise<void> {
  const start = await bestBlock(api);
  for (let b = start; b <= start + blocks; b++) {
    if (await check()) return;
    await waitForBlock(api, b + 1);
  }
  expect(await check(), 'condition not met in time').toBe(true);
}

/**
 * A signer shaped like a browser wallet's (SubWallet, Talisman, the
 * polkadot.js extension): the app only sees `signPayload`, never the key.
 */
export function walletSigner(api: GearApi, pair: IKeyringPair): { address: string; signer: InjectedSigner } {
  let id = 0;
  return {
    address: pair.address,
    signer: {
      signPayload: async (payload: SignerPayloadJSON) => {
        const ext = api.registry.createType('ExtrinsicPayload', payload, { version: payload.version });
        const { signature } = ext.sign(pair);
        return { id: ++id, signature };
      },
    },
  };
}

/** SCALE string. */
function scaleString(s: string): Uint8Array {
  const bytes = new TextEncoder().encode(s);
  return u8aConcat(compactToU8a(bytes.length), bytes);
}

/**
 * Deploys the bridged VFT token code from Vara mainnet (WUSDT / WUSDC) and
 * sets it up as the bridge has: roles, and room in its sharded maps
 * (capacities must be 2^n - 1). Returns its program id.
 */
export async function deployBridgedToken(api: GearApi, admin: IKeyringPair, code: Uint8Array): Promise<`0x${string}`> {
  const init = u8aToHex(u8aConcat(scaleString('New'), scaleString('Bridged Tether USD'), scaleString('WUSDT'), new Uint8Array([6])));
  const gas = await api.program.calculateGas.initUpload(admin.publicKey, code, init, 0, true);
  const { programId, extrinsic } = api.program.upload({
    code,
    initPayload: init,
    gasLimit: (gas.min_limit.toBigInt() * 12n) / 10n,
  });
  await submit(api, extrinsic as any, admin);
  await eventually(api, async () => api.program.exists(programId));
  const me = admin.publicKey;
  for (const [service, method, args] of [
    ['VftAdmin', 'SetMinter', me],
    ['VftAdmin', 'SetPauser', me],
    ['VftAdmin', 'AppendBalancesShard', u32(1023)],
    ['VftAdmin', 'AppendAllowancesShard', u32(1023)],
    ['VftExtension', 'AllocateNextBalancesShard', new Uint8Array()],
    ['VftExtension', 'AllocateNextAllowancesShard', new Uint8Array()],
  ] as const) {
    await sendToToken(api, admin, programId, service, method, args);
  }
  return programId;
}

/** Sends a raw Sails v1 call to a token as `from`, and waits for it to land. */
export async function sendToToken(
  api: GearApi,
  from: IKeyringPair,
  token: `0x${string}`,
  service: string,
  method: string,
  ...args: Uint8Array[]
): Promise<void> {
  const payload = encodeVftCall(service, method, ...args);
  const gas = await api.program.calculateGas.handle(from.publicKey, token, payload, 0, false);
  const tx = api.message.send({ destination: token, payload, gasLimit: (gas.min_limit.toBigInt() * 12n) / 10n, value: 0 });
  await submit(api, tx as any, from);
}

/** Mints `amount` of the test token to `to`, as its admin. */
export async function mintToken(api: GearApi, admin: IKeyringPair, token: `0x${string}`, to: string, amount: bigint) {
  await sendToToken(api, admin, token, 'VftAdmin', 'Mint', hexToU8a(toActorId(to)), u256(amount));
}

function u32(n: number): Uint8Array {
  return new Uint8Array([n & 0xff, (n >> 8) & 0xff, (n >> 16) & 0xff, (n >>> 24) & 0xff]);
}
