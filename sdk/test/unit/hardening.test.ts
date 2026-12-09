import { describe, expect, it } from 'vitest';
import type { GearApi } from '@gear-js/api';
import { Uzoza, UzozaError, VARA, callRef } from '../../src/index.js';
import { SignerQueue } from '../../src/queue.js';
import { submitError } from '../../src/client.js';

const ALICE = '5GrwvaEF5zXb26Fz9rcQpDWS57CtERHpNehXCPcNoHGKutQY';
const BOB = '5FHneW46xGXgs5mUiveU4sbTyGBzmstUspZC92UhjJM694ty';
const PROGRAM = `0x${'aa'.repeat(32)}` as const;
const REF = callRef('r');

/** An API that fails the test if the SDK touches the network. */
const offline = new Proxy({} as GearApi, {
  get(_t, prop) {
    if (prop === 'then') return undefined;
    throw new Error(`network used: api.${String(prop)}`);
  },
});
const rail = new Uzoza(offline, PROGRAM);
const signer = { address: ALICE, signer: {} as any };

async function invalid(p: Promise<unknown>, pattern: RegExp) {
  const e = await p.then(
    () => null,
    (x: unknown) => x,
  );
  expect(e).toBeInstanceOf(UzozaError);
  expect((e as UzozaError).code).toBe('InvalidInput');
  expect((e as UzozaError).beforeSending).toBe(true);
  expect((e as UzozaError).message).toMatch(pattern);
}

describe('input checks run before any network call', () => {
  it('rejects bad amounts', async () => {
    await invalid(rail.createVault(signer, 5 as any), /bigint/);
    await invalid(rail.createVault(signer, -1n), /out of range/);
    await invalid(rail.createVault(signer, 1n << 128n), /out of range/);
    await invalid(rail.pay(signer, { vaultId: 1, payee: BOB, amount: 1.5 as any, callRef: REF }), /amount/);
  });

  it('rejects bad ids, blocks and refs', async () => {
    await invalid(rail.deposit(signer, -1, VARA), /vaultId/);
    await invalid(rail.deposit(signer, 1.5, VARA), /vaultId/);
    await invalid(rail.closeTab(signer, Number.MAX_SAFE_INTEGER + 1), /tabId/);
    await invalid(rail.pay(signer, { vaultId: 1, payee: BOB, amount: VARA, callRef: '0x1234' as any }), /callRef/);
    await invalid(
      rail.openTab(signer, { vaultId: 1, provider: BOB, limit: VARA, perDrawCap: VARA, expiresAt: 2 ** 32 }),
      /expiresAt/,
    );
  });

  it('rejects bad addresses and signers', async () => {
    await invalid(rail.pay(signer, { vaultId: 1, payee: 'nope', amount: VARA, callRef: REF }), /payee/);
    await invalid(rail.pay({} as any, { vaultId: 1, payee: BOB, amount: VARA, callRef: REF }), /signer/);
    await invalid(rail.vault(-3), /vaultId/);
    await invalid(rail.verifyPayment({ vaultId: 1, callRef: REF, payee: 'x', asset: 'VARA', minAmount: 0n }), /payee/);
    expect(() => new Uzoza(offline, '0x12' as any)).toThrow(UzozaError);
  });

  it('checks every mandate field', async () => {
    const terms = {
      perPaymentCap: VARA,
      periodCap: VARA,
      periodBlocks: 100,
      lifetimeCap: VARA,
      expiresAt: 1_000,
      payees: [BOB],
    };
    await invalid(rail.grant(signer, 1, BOB, { ...terms, periodBlocks: -1 }), /periodBlocks/);
    await invalid(rail.grant(signer, 1, BOB, { ...terms, payees: [BOB, 'bad'] }), /payees\[1\]/);
    await invalid(rail.grant(signer, 1, BOB, { ...terms, payees: undefined as any }), /payees/);
    await invalid(rail.grant(signer, 1, BOB, { ...terms, lifetimeCap: 1 as any }), /lifetimeCap/);
  });

  it('checks transaction options', async () => {
    await invalid(rail.withdraw(signer, 1, VARA, { gasMarginPercent: 101 }), /gasMarginPercent/);
    await invalid(rail.withdraw(signer, 1, VARA, { voucher: '0xabc' as any }), /voucher/);
    await invalid(rail.admin.raiseVaultCap(signer, -5n), /newCap/);
  });
});

describe('SignerQueue', () => {
  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

  it('runs one key at a time, in order', async () => {
    const q = new SignerQueue();
    const log: string[] = [];
    const task = (name: string, ms: number) => async () => {
      log.push(`start ${name}`);
      await sleep(ms);
      log.push(`end ${name}`);
      return name;
    };
    const results = await Promise.all([q.run('a', task('a1', 20)), q.run('a', task('a2', 1)), q.run('a', task('a3', 5))]);
    expect(results).toEqual(['a1', 'a2', 'a3']);
    expect(log).toEqual(['start a1', 'end a1', 'start a2', 'end a2', 'start a3', 'end a3']);
    await sleep(0);
    expect(q.size).toBe(0);
  });

  it('runs different keys in parallel', async () => {
    const q = new SignerQueue();
    const log: string[] = [];
    await Promise.all([
      q.run('a', async () => {
        log.push('a start');
        await sleep(20);
        log.push('a end');
      }),
      q.run('b', async () => {
        log.push('b start');
        await sleep(1);
        log.push('b end');
      }),
    ]);
    expect(log).toEqual(['a start', 'b start', 'b end', 'a end']);
  });

  it('keeps going after a failure, and reports it to its caller', async () => {
    const q = new SignerQueue();
    const first = q.run('a', async () => {
      throw new Error('boom');
    });
    const second = q.run('a', async () => 'ok');
    await expect(first).rejects.toThrow('boom');
    await expect(second).resolves.toBe('ok');
  });
});

describe('submitError', () => {
  it('recognises a wallet refusal', () => {
    for (const m of ['Cancelled', 'Rejected by user', 'User denied the request']) {
      const e = submitError(new Error(m));
      expect(e.code).toBe('Rejected');
      expect(e.beforeSending).toBe(true);
    }
  });

  it('recognises missing fees', () => {
    const e = submitError('1010: Invalid Transaction: Inability to pay some fees , e.g. account balance too low');
    expect(e.code).toBe('TxFailed');
    expect(e.message).toMatch(/fees/);
    expect(e.beforeSending).toBe(true);
  });

  it('keeps other failures, with the cause', () => {
    const cause = new Error('something else');
    const e = submitError(cause);
    expect(e.code).toBe('TxFailed');
    expect(e.beforeSending).toBe(false);
    expect(e.details.cause).toBe(cause);
  });
});
