import { expect } from 'vitest';
import type { GearApi } from '@gear-js/api';
import type { SubmittableExtrinsic } from '@polkadot/api/types';
import type { Signer as InjectedSigner, SignerPayloadJSON } from '@polkadot/types/types';
import type { IKeyringPair } from '@polkadot/types/types';
import { UzozaError, toActorId } from '../../src/index.js';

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
