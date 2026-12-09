/**
 * End-to-end tests against a running dev node (`gear --dev`), where the dev
 * accounts (//Alice, //Bob, ...) are funded:
 *
 *   UZOZA_E2E_ENDPOINT=ws://127.0.0.1:9944 npm run test:e2e
 *
 * Deploys a fresh rail from program/target/wasm32-gear/release, then runs
 * every SDK call through success and refusal, with balance checks.
 * The tests share one deployment and run in order. Skipped when
 * UZOZA_E2E_ENDPOINT is not set.
 *
 * Cast:
 *   Alice   deployer and admin
 *   Eve     vault owner, signing through a browser-wallet-style signer
 *   Bob     agent with a normal mandate
 *   Ferdie  agent with a small lifetime cap
 *   Charlie payee and tab provider
 *   Dave    not on any whitelist; direct payer
 *   fresh   agents created per test (zero balance, or short expiry)
 */
import { readFileSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { GearApi } from '@gear-js/api';
import { Keyring } from '@polkadot/keyring';
import { blake2AsHex, cryptoWaitReady } from '@polkadot/util-crypto';
import type { IKeyringPair } from '@polkadot/types/types';
import { UzozaRailClient } from '../../src/generated/lib.js';
import { type MandateTerms, type Signer, Uzoza, UzozaError, VARA, callRef, randomCallRef, toActorId } from '../../src/index.js';
import {
  deployBridgedToken,
  mintToken,
  sendToToken,
  bestBlock,
  eventually,
  expectRefused,
  freeBalance,
  nonce,
  submit,
  waitForBlock,
  walletSigner,
} from './helpers.js';

const ENDPOINT = process.env.UZOZA_E2E_ENDPOINT;
const WASM = new URL('../../../program/target/wasm32-gear/release/uzoza_rail.opt.wasm', import.meta.url);
/** The bridged VFT token code deployed on Vara mainnet as WUSDT and WUSDC. */
const TOKEN_WASM = new URL('../../../program/tests/fixtures/bridged_vft.wasm', import.meta.url);
const USDT = 1_000_000n;
const TOKEN_CAP = 5_000n * USDT;
const CAP = 1_000n * VARA;

describe.skipIf(!ENDPOINT)('UZOZA rail end to end', () => {
  let api: GearApi;
  let rail: Uzoza;
  let keyring: Keyring;
  let alice: IKeyringPair, bob: IKeyringPair, charlie: IKeyringPair, dave: IKeyringPair;
  let eve: IKeyringPair, ferdie: IKeyringPair;
  let owner: Signer; // Eve through a wallet-style signer
  let vaultId: number;
  let bouncer: `0x${string}`; // a program payee that cannot accept value
  let ed: bigint;
  let usdt: `0x${string}`; // the bridged token, deployed on the dev node

  const terms = async (over: Partial<MandateTerms> = {}): Promise<MandateTerms> => ({
    perPaymentCap: 5n * VARA,
    periodCap: 20n * VARA,
    periodBlocks: 10_000,
    lifetimeCap: 100n * VARA,
    expiresAt: (await bestBlock(api)) + 5_000,
    payees: [charlie.address],
    ...over,
  });

  /** A new account, optionally funded by Alice. */
  const freshAccount = async (fund: bigint): Promise<IKeyringPair> => {
    const pair = keyring.addFromUri(`//uzoza-e2e-${randomBytes(8).toString('hex')}`);
    if (fund > 0n) await submit(api, api.balance.transfer(pair.address, fund) as any, alice);
    return pair;
  };

  beforeAll(async () => {
    await cryptoWaitReady();
    keyring = new Keyring({ type: 'sr25519', ss58Format: 137 });
    [alice, bob, charlie, dave, eve, ferdie] = ['//Alice', '//Bob', '//Charlie', '//Dave', '//Eve', '//Ferdie'].map((u) =>
      keyring.addFromUri(u),
    );
    api = await GearApi.create({ providerAddress: ENDPOINT });
    ed = api.existentialDeposit.toBigInt();
    owner = walletSigner(api, eve);

    // Only some dev accounts are endowed on a `gear --dev` chain; fund the rest.
    for (const who of [charlie, dave, eve, ferdie]) {
      if ((await freeBalance(api, who.address)) < 1_000n * VARA) {
        await submit(api, api.balance.transfer(who.address, 10_000n * VARA) as any, alice);
      }
    }

    // The real bridged token code, with Alice as its admin (like the bridge).
    usdt = await deployBridgedToken(api, alice, readFileSync(TOKEN_WASM));

    // Deploy the rail, accepting the token. The deployer (Alice) becomes admin.
    const code = readFileSync(WASM);
    const deployer = new UzozaRailClient(api);
    const up = deployer.newCtorFromCode(code, CAP, [{ token: usdt, vault_cap: TOKEN_CAP }]).withAccount(alice);
    await up.calculateGas();
    await (await up.signAndSend()).response();
    rail = new Uzoza(api, deployer.programId);

    // A second instance from the same code acts as a payee that bounces:
    // programs cannot run on the zero gas the rail sends value with.
    const second = new UzozaRailClient(api);
    const create = second.newCtorFromCodeId(blake2AsHex(code, 256) as `0x${string}`, CAP, []).withAccount(alice);
    await create.calculateGas();
    await (await create.signAndSend()).response();
    bouncer = second.programId;
  });

  afterAll(async () => {
    await api?.disconnect();
  });

  describe('deployment', () => {
    it('starts unpaused, with the cap and Alice as admin', async () => {
      const cfg = await rail.config();
      expect(cfg).toMatchObject({ vaultCap: CAP, admin: toActorId(alice.address), pendingAdmin: null, paused: false });
      expect(cfg.maxPayees).toBe(32);
      expect(await rail.totalOwed()).toBe(0n);
    });
  });

  describe('vaults (owner signs through a wallet-style signer)', () => {
    it('creates a vault owned by the signer and moves exactly the deposit', async () => {
      const before = await rail.totalOwed();
      const { result, txHash, blockHash } = await rail.createVault(owner, 50n * VARA);
      vaultId = result;
      expect(txHash).toMatch(/^0x[0-9a-f]{64}$/);
      expect(blockHash).toMatch(/^0x[0-9a-f]{64}$/);
      expect(await rail.totalOwed()).toBe(before + 50n * VARA);
      expect(await rail.vault(vaultId)).toEqual({
        id: vaultId,
        owner: toActorId(eve.address),
        asset: 'VARA',
        balance: 50n * VARA,
        reserved: 0n,
        inFlight: 0n,
        pendingIn: 0n,
      });
      expect((await rail.vaultsOf(eve.address)).map((v) => v.id)).toEqual([vaultId]);
    });

    it('deposits up to the cap and no further', async () => {
      const { result } = await rail.deposit(owner, vaultId, 10n * VARA);
      expect(result).toBe(60n * VARA);
      await expectRefused(rail.deposit(owner, vaultId, CAP), 'VaultCapExceeded');
      await expectRefused(rail.createVault(owner, CAP + 1n), 'VaultCapExceeded');
      await expectRefused(rail.createVault(owner, 0n), 'ZeroAmount');
    });

    it('lets nobody but the owner deposit or withdraw', async () => {
      await expectRefused(rail.deposit(bob, vaultId, VARA), 'NotVaultOwner');
      await expectRefused(rail.withdraw(bob, vaultId, VARA), 'NotVaultOwner');
      await expectRefused(rail.withdraw(alice, vaultId, VARA), 'NotVaultOwner');
      await expectRefused(rail.closeVault(bob, vaultId), 'NotVaultOwner');
      await expectRefused(rail.withdraw(owner, vaultId, 61n * VARA), 'InsufficientBalance');
      await expectRefused(rail.deposit(owner, 9_999, VARA), 'VaultNotFound');
    });

    it('withdraws to the owner', async () => {
      const before = await freeBalance(api, eve.address);
      const { result } = await rail.withdraw(owner, vaultId, 5n * VARA);
      expect(result).toBe(55n * VARA);
      const gained = (await freeBalance(api, eve.address)) - before;
      // 5 VARA back, minus this call's fee.
      expect(gained).toBeGreaterThan(4n * VARA);
      expect(gained).toBeLessThanOrEqual(5n * VARA);
    });
  });

  describe('dry run', () => {
    it('refuses before signing: no nonce used, no fee paid', async () => {
      const n = await nonce(api, bob.address);
      const bal = await freeBalance(api, bob.address);
      await expectRefused(
        rail.pay(bob, { vaultId, payee: charlie.address, amount: VARA, callRef: randomCallRef() }),
        'MandateNotFound',
      );
      expect(await nonce(api, bob.address)).toBe(n);
      expect(await freeBalance(api, bob.address)).toBe(bal);
    });
  });

  describe('mandates', () => {
    it('rejects malformed terms and the owner as agent', async () => {
      await expectRefused(rail.grant(owner, vaultId, bob.address, await terms({ payees: [] })), 'InvalidMandate');
      await expectRefused(rail.grant(owner, vaultId, bob.address, await terms({ perPaymentCap: 0n })), 'InvalidMandate');
      await expectRefused(
        rail.grant(owner, vaultId, bob.address, await terms({ perPaymentCap: 30n * VARA })),
        'InvalidMandate',
      );
      await expectRefused(rail.grant(owner, vaultId, bob.address, await terms({ expiresAt: 1 })), 'InvalidMandate');
      await expectRefused(rail.grant(owner, vaultId, eve.address, await terms()), 'OwnerCannotBeAgent');
      await expectRefused(rail.grant(bob, vaultId, bob.address, await terms()), 'NotVaultOwner');
    });

    it('grants Bob a mandate the queries report back', async () => {
      const t = await terms({ payees: [charlie.address, bouncer] });
      await rail.grant(owner, vaultId, bob.address, t);
      const m = await rail.mandate(vaultId, bob.address);
      expect(m).toMatchObject({
        vaultId,
        agent: toActorId(bob.address),
        spentInPeriod: 0n,
        spentTotal: 0n,
        remainingInPeriod: 20n * VARA,
        remainingLifetime: 100n * VARA,
        expired: false,
      });
      expect(m?.terms.payees.sort()).toEqual([toActorId(charlie.address), bouncer].sort());
      expect(await rail.agentsOf(vaultId)).toEqual([toActorId(bob.address)]);
      expect(await rail.mandatesOf(bob.address)).toEqual([vaultId]);
    });
  });

  describe('pay', () => {
    const ref = callRef('request-1');

    it('pays the payee exactly and returns a receipt', async () => {
      const before = await freeBalance(api, charlie.address);
      const { result } = await rail.pay(bob, { vaultId, payee: charlie.address, amount: 2n * VARA, callRef: ref });
      expect(result.status).toBe('paid');
      if (result.status !== 'paid') return;
      expect(result.receipt).toMatchObject({
        kind: 'Pay',
        vaultId,
        tabId: null,
        agent: toActorId(bob.address),
        payee: toActorId(charlie.address),
        amount: 2n * VARA,
        callRef: ref,
      });
      expect(await freeBalance(api, charlie.address)).toBe(before + 2n * VARA);
      expect((await rail.vault(vaultId))?.balance).toBe(53n * VARA);
      expect((await rail.mandate(vaultId, bob.address))?.remainingInPeriod).toBe(18n * VARA);
    });

    it('lets the provider verify the payment', async () => {
      const args = { vaultId, callRef: ref, payee: charlie.address, asset: 'VARA' as const, minAmount: 2n * VARA };
      expect((await rail.verifyPayment(args))?.amount).toBe(2n * VARA);
      expect(await rail.verifyPayment({ ...args, payee: dave.address })).toBeNull();
      expect(await rail.verifyPayment({ ...args, minAmount: 2n * VARA + 1n })).toBeNull();
      expect(await rail.verifyPayment({ ...args, callRef: callRef('never-paid') })).toBeNull();
      // Priced in a token: a VARA payment never passes for it.
      expect(await rail.verifyPayment({ ...args, asset: usdt })).toBeNull();
      expect((await rail.receiptFor(vaultId, ref))?.callRef).toBe(ref);
      expect((await rail.recentReceipts(vaultId, 5)).map((r) => r.callRef)).toContain(ref);
    });

    it('enforces every mandate rule before sending', async () => {
      const pay = (payee: string, amount: bigint, r = randomCallRef()) => rail.pay(bob, { vaultId, payee, amount, callRef: r });
      await expectRefused(pay(charlie.address, VARA, ref), 'DuplicateCallRef');
      await expectRefused(pay(dave.address, VARA), 'PayeeNotAllowed');
      await expectRefused(pay(charlie.address, 5n * VARA + 1n), 'PerPaymentCapExceeded');
      await expectRefused(pay(charlie.address, 0n), 'ZeroAmount');
      await expectRefused(pay(charlie.address, ed - 1n), 'BelowExistentialDeposit');
      await expectRefused(rail.pay(bob, { vaultId: 9_999, payee: charlie.address, amount: VARA, callRef: randomCallRef() }), 'VaultNotFound');
    });

    it('stops at the period budget', async () => {
      // 18 VARA left in the period: 5 + 5 + 5 + 3, then nothing.
      for (const amount of [5n, 5n, 5n, 3n]) {
        await rail.pay(bob, { vaultId, payee: charlie.address, amount: amount * VARA, callRef: randomCallRef() });
      }
      expect((await rail.mandate(vaultId, bob.address))?.remainingInPeriod).toBe(0n);
      await expectRefused(
        rail.pay(bob, { vaultId, payee: charlie.address, amount: VARA, callRef: randomCallRef() }),
        'PeriodBudgetExceeded',
      );
      // Give Bob a fresh budget for the rest of the suite.
      await rail.grant(owner, vaultId, bob.address, await terms({ payees: [charlie.address, bouncer] }));
    });

    it('stops at the lifetime cap', async () => {
      await rail.grant(owner, vaultId, ferdie.address, await terms({ perPaymentCap: 2n * VARA, lifetimeCap: 3n * VARA }));
      await rail.pay(ferdie, { vaultId, payee: charlie.address, amount: 2n * VARA, callRef: randomCallRef() });
      await expectRefused(
        rail.pay(ferdie, { vaultId, payee: charlie.address, amount: 2n * VARA, callRef: randomCallRef() }),
        'LifetimeCapExceeded',
      );
      await rail.revoke(owner, vaultId, ferdie.address);
    });

    it('credits a bounced payment back to the vault and the budget', async () => {
      const vaultBefore = (await rail.vault(vaultId))!.balance;
      const budgetBefore = (await rail.mandate(vaultId, bob.address))!.remainingInPeriod;
      const r = randomCallRef();
      const { result } = await rail.pay(bob, { vaultId, payee: bouncer, amount: 2n * VARA, callRef: r });
      expect(result).toEqual({ status: 'bounced', amount: 2n * VARA });
      expect((await rail.vault(vaultId))?.balance).toBe(vaultBefore);
      expect((await rail.vault(vaultId))?.inFlight).toBe(0n);
      expect((await rail.mandate(vaultId, bob.address))?.remainingInPeriod).toBe(budgetBefore);
      expect(await rail.receiptFor(vaultId, r)).toBeNull();
    });
  });

  describe('payDirect', () => {
    it('forwards the payer’s own VARA with a receipt, once per call_ref', async () => {
      const ref = callRef('direct-1');
      const before = await freeBalance(api, charlie.address);
      const { result } = await rail.payDirect(dave, { payee: charlie.address, amount: 3n * VARA, callRef: ref });
      expect(result.status).toBe('paid');
      expect(await freeBalance(api, charlie.address)).toBe(before + 3n * VARA);
      const r = await rail.verifyDirectPayment({ payer: dave.address, callRef: ref, payee: charlie.address, asset: 'VARA', minAmount: 3n * VARA });
      expect(r).toMatchObject({ kind: 'Direct', vaultId: null, agent: toActorId(dave.address) });
      await expectRefused(rail.payDirect(dave, { payee: charlie.address, amount: VARA, callRef: ref }), 'DuplicateCallRef');
      await expectRefused(rail.payDirect(dave, { payee: charlie.address, amount: 0n, callRef: randomCallRef() }), 'ZeroAmount');
    });

    it('returns a bounced direct payment to the payer', async () => {
      const { result } = await rail.payDirect(dave, { payee: bouncer, amount: 2n * VARA, callRef: randomCallRef() });
      expect(result).toEqual({ status: 'bounced', amount: 2n * VARA });
    });
  });

  describe('vouchers', () => {
    it('lets an agent with zero VARA pay, with gas from a voucher', async () => {
      const agent = await freshAccount(0n);
      expect(await freeBalance(api, agent.address)).toBe(0n);
      await rail.grant(owner, vaultId, agent.address, await terms());

      const { extrinsic, voucherId } = await api.voucher.issue(toActorId(agent.address), 20n * VARA, 1_000, [rail.programId]);
      await submit(api, extrinsic as any, alice);

      const before = await freeBalance(api, charlie.address);
      const ref = randomCallRef();
      const { result } = await rail.pay(agent, { vaultId, payee: charlie.address, amount: VARA, callRef: ref }, { voucher: voucherId });
      expect(result.status).toBe('paid');
      expect(await freeBalance(api, charlie.address)).toBe(before + VARA);
      expect(await freeBalance(api, agent.address)).toBe(0n);
      await rail.revoke(owner, vaultId, agent.address);
    });
  });

  describe('tabs', () => {
    let tabId: number;

    it('opens a tab with its automatic close scheduled', async () => {
      const reservedBefore = (await rail.vault(vaultId))!.reserved;
      const { result } = await rail.openTab(bob, {
        vaultId,
        provider: charlie.address,
        limit: 5n * VARA,
        perDrawCap: VARA / 2n,
        expiresAt: (await bestBlock(api)) + 1_000,
      });
      tabId = result;
      const tab = await rail.tab(tabId);
      expect(tab).toMatchObject({ vaultId, provider: toActorId(charlie.address), limit: 5n * VARA, drawn: 0n, autoClose: true });
      expect((await rail.vault(vaultId))?.reserved).toBe(reservedBefore + 5n * VARA);
      expect((await rail.tabsOf(vaultId)).map((t) => t.id)).toContain(tabId);
      expect((await rail.tabsOfProvider(charlie.address)).map((t) => t.id)).toContain(tabId);
    });

    it('refuses bad tabs', async () => {
      const expiresAt = (await bestBlock(api)) + 100;
      const open = (over: object) =>
        rail.openTab(bob, { vaultId, provider: charlie.address, limit: VARA, perDrawCap: VARA / 2n, expiresAt, ...over });
      await expectRefused(open({ provider: dave.address }), 'PayeeNotAllowed');
      await expectRefused(open({ perDrawCap: 2n * VARA }), 'InvalidTab');
      await expectRefused(open({ limit: 0n }), 'InvalidTab');
      await expectRefused(open({ expiresAt: 1 }), 'InvalidTab');
      await expectRefused(rail.openTab(owner, { vaultId, provider: charlie.address, limit: CAP, perDrawCap: VARA, expiresAt }), 'InsufficientBalance');
    });

    it('lets only the provider draw, within the caps', async () => {
      let paidOut = 0n;
      for (const i of [1, 2, 3]) {
        const { result } = await rail.draw(charlie, { tabId, amount: VARA / 2n, callRef: callRef(`draw-${i}`) });
        expect(result.receipt).toMatchObject({ kind: 'Draw', tabId, amount: VARA / 2n });
        paidOut += result.paidOut;
        expect(result.remaining).toBe(5n * VARA - (BigInt(i) * VARA) / 2n);
      }
      // Paid in the reply once 1 VARA (the existential deposit) is due.
      expect(paidOut).toBeGreaterThanOrEqual(VARA);
      await expectRefused(rail.draw(charlie, { tabId, amount: VARA, callRef: randomCallRef() }), 'PerDrawCapExceeded');
      await expectRefused(rail.draw(bob, { tabId, amount: 1n, callRef: randomCallRef() }), 'NotTabProvider');
      await expectRefused(rail.draw(charlie, { tabId, amount: 1n, callRef: callRef('draw-1') }), 'DuplicateCallRef');
      await expectRefused(rail.draw(charlie, { tabId: 9_999, amount: 1n, callRef: randomCallRef() }), 'TabNotFound');
      await expectRefused(rail.closeTab(dave, tabId), 'TabCloseNotAllowed');
      (globalThis as any).__paidOut = paidOut;
    });

    it('closes: undrawn back to the vault, drawn to the provider', async () => {
      const paidOut: bigint = (globalThis as any).__paidOut;
      const reservedBefore = (await rail.vault(vaultId))!.reserved;
      const { result: s } = await rail.closeTab(bob, tabId);
      expect(s).toMatchObject({ tabId, vaultId, drawn: (3n * VARA) / 2n, returnedToVault: 5n * VARA - (3n * VARA) / 2n });
      expect(paidOut + s.paidToProvider + s.creditedToProvider).toBe(s.drawn);
      expect(await rail.tab(tabId)).toBeNull();
      // Draws already paid out left the reservation as they happened, so
      // closing releases the rest of the limit.
      expect((await rail.vault(vaultId))?.reserved).toBe(reservedBefore - (5n * VARA - paidOut));
    });

    it('pays out credits, or says there are none', async () => {
      const credits = await rail.creditsOf(charlie.address);
      if (credits >= ed) {
        const { result } = await rail.claimCredits(charlie);
        expect(result).toBe(credits);
        expect(await rail.creditsOf(charlie.address)).toBe(0n);
      } else if (credits === 0n) {
        await expectRefused(rail.claimCredits(charlie), 'NoCredits');
      }
    });

    it('closes an expired tab automatically', async () => {
      const expiresAt = (await bestBlock(api)) + 4;
      const { result: id } = await rail.openTab(bob, { vaultId, provider: charlie.address, limit: VARA, perDrawCap: VARA, expiresAt });
      expect((await rail.tab(id))?.autoClose).toBe(true);
      await waitForBlock(api, expiresAt);
      await eventually(api, async () => (await rail.tab(id)) === null);
      expect((await rail.tabsOf(vaultId)).map((t) => t.id)).not.toContain(id);
    });
  });

  describe('expiry and revocation', () => {
    it('stops an agent once its mandate expires', async () => {
      const agent = await freshAccount(10n * VARA);
      const expiresAt = (await bestBlock(api)) + 4;
      await rail.grant(owner, vaultId, agent.address, await terms({ expiresAt }));
      await waitForBlock(api, expiresAt + 1);
      expect((await rail.mandate(vaultId, agent.address))?.expired).toBe(true);
      await expectRefused(
        rail.pay(agent, { vaultId, payee: charlie.address, amount: VARA, callRef: randomCallRef() }),
        'MandateExpired',
      );
      await rail.revoke(owner, vaultId, agent.address);
    });

    it('revoking an agent closes the tabs it opened', async () => {
      const { result: id } = await rail.openTab(bob, {
        vaultId,
        provider: charlie.address,
        limit: VARA,
        perDrawCap: VARA,
        expiresAt: (await bestBlock(api)) + 1_000,
      });
      await rail.revoke(owner, vaultId, bob.address);
      expect(await rail.mandate(vaultId, bob.address)).toBeNull();
      expect(await rail.tab(id)).toBeNull();
      expect((await rail.vault(vaultId))?.reserved).toBe(0n);
      await expectRefused(
        rail.pay(bob, { vaultId, payee: charlie.address, amount: VARA, callRef: randomCallRef() }),
        'MandateNotFound',
      );
    });
  });

  describe('hardening', () => {
    it('sends many payments from one agent at once without nonce clashes', async () => {
      await rail.grant(owner, vaultId, bob.address, await terms({ payees: [charlie.address, bouncer] }));
      const refs = Array.from({ length: 5 }, () => randomCallRef());
      const results = await Promise.all(
        refs.map((r) => rail.pay(bob, { vaultId, payee: charlie.address, amount: VARA, callRef: r })),
      );
      expect(results.map((x) => x.result.status)).toEqual(Array(5).fill('paid'));
      for (const r of refs) expect(await rail.receiptFor(vaultId, r)).not.toBeNull();
    });

    it('payOnce returns the existing receipt on a retry instead of paying twice', async () => {
      const args = { vaultId, payee: charlie.address, amount: VARA, callRef: randomCallRef() };
      const first = await rail.payOnce(bob, args);
      expect(first).toMatchObject({ replayed: false });
      expect(first.tx?.txHash).toMatch(/^0x/);
      const vaultAfterFirst = (await rail.vault(vaultId))!.balance;

      const retry = await rail.payOnce(bob, args);
      expect(retry.replayed).toBe(true);
      expect(retry.tx).toBeNull();
      expect(retry.outcome).toEqual(first.outcome);
      expect((await rail.vault(vaultId))!.balance).toBe(vaultAfterFirst);

      // Same call_ref, different payment: still refused.
      await expectRefused(rail.payOnce(bob, { ...args, amount: 2n * VARA }), 'DuplicateCallRef');
    });

    it('streams receipts to a provider as they land', async () => {
      const seen: string[] = [];
      const stop = await rail.onReceipt((r) => seen.push(r.callRef), { payee: charlie.address, vaultId });
      const ref = randomCallRef();
      await rail.pay(bob, { vaultId, payee: charlie.address, amount: VARA, callRef: ref });
      await eventually(api, async () => seen.includes(ref));
      stop();
    });

    it('waits for finality when asked', async () => {
      const { result, blockHash } = await rail.pay(
        bob,
        { vaultId, payee: charlie.address, amount: VARA, callRef: randomCallRef() },
        { waitFor: 'finalized' },
      );
      expect(result.status).toBe('paid');
      const finalized = await api.blocks.getFinalizedHead();
      const finalizedNumber = (await api.blocks.getBlockNumber(finalized.toHex())).toNumber();
      const blockNumber = (await api.blocks.getBlockNumber(blockHash)).toNumber();
      expect(finalizedNumber).toBeGreaterThanOrEqual(blockNumber);
    });

    it('refuses to connect to something that is not the rail', async () => {
      const bad = Uzoza.connect({ api, programId: toActorId(dave.address) });
      await expect(bad).rejects.toMatchObject({ code: 'Unavailable' });
      const ok = await Uzoza.connect({ api, programId: rail.programId });
      expect((await ok.config()).vaultCap).toBeGreaterThan(0n);
    });

    it('reports a missing fee balance as TxFailed, before anything lands', async () => {
      const broke = await freshAccount(0n);
      await rail.grant(owner, vaultId, broke.address, await terms());
      const err = await rail
        .pay(broke, { vaultId, payee: charlie.address, amount: VARA, callRef: randomCallRef() })
        .then(() => null, (e) => e);
      expect(err).toBeInstanceOf(UzozaError);
      expect(err.code).toBe('TxFailed');
      expect(err.beforeSending).toBe(true);
      await rail.revoke(owner, vaultId, broke.address);
    });
  });

  describe('stablecoins (real WUSDT code)', () => {
    let tVault: number;
    const solvent = async () => expect(await rail.totalOwed(usdt)).toBe(await rail.tokenBalance(usdt, rail.programId));

    it('lists the token in the config', async () => {
      const cfg = await rail.config();
      expect(cfg.tokens).toEqual([{ token: usdt, vaultCap: TOKEN_CAP }]);
    });

    it('opens and funds a WUSDT vault from the owner’s wallet: approve, create, deposit', async () => {
      await mintToken(api, alice, usdt, eve.address, 100n * USDT);
      // Without approval, a deposit is refused by the token and nothing moves.
      const empty = (await rail.createTokenVault(owner, usdt)).result;
      const { result: refused } = await rail.depositToken(owner, empty, USDT, { approve: false });
      expect(refused).toEqual({ status: 'failed', balance: 0n });
      await rail.closeTokenVault(owner, empty);

      const { vaultId, deposit } = await rail.openTokenVault(owner, usdt, 40n * USDT);
      tVault = vaultId;
      expect(deposit).toEqual({ status: 'done', balance: 40n * USDT });
      const v = await rail.vault(tVault);
      expect(v).toMatchObject({ asset: usdt, balance: 40n * USDT, pendingIn: 0n, owner: toActorId(eve.address) });
      expect(await rail.tokenBalance(usdt, eve.address)).toBe(60n * USDT);
      await solvent();
      // VARA calls on a token vault are refused.
      await expectRefused(rail.deposit(owner, tVault, VARA), 'WrongAsset');
    });

    it('pays a millionth of a dollar, with a receipt that names the asset', async () => {
      await rail.grant(owner, tVault, bob.address, {
        perPaymentCap: 5n * USDT,
        periodCap: 20n * USDT,
        periodBlocks: 10_000,
        lifetimeCap: 30n * USDT,
        expiresAt: (await bestBlock(api)) + 5_000,
        payees: [charlie.address],
      });
      const ref = randomCallRef();
      const { result } = await rail.pay(bob, { vaultId: tVault, payee: charlie.address, amount: 1n, callRef: ref });
      expect(result.status).toBe('paid');
      if (result.status !== 'paid') return;
      expect(result.receipt).toMatchObject({ asset: usdt, amount: 1n });
      expect(await rail.tokenBalance(usdt, charlie.address)).toBe(1n);
      const args = { vaultId: tVault, callRef: ref, payee: charlie.address, minAmount: 1n };
      expect(await rail.verifyPayment({ ...args, asset: usdt })).not.toBeNull();
      expect(await rail.verifyPayment({ ...args, asset: 'VARA' })).toBeNull();
      await expectRefused(
        rail.pay(bob, { vaultId: tVault, payee: charlie.address, amount: 6n * USDT, callRef: randomCallRef() }),
        'PerPaymentCapExceeded',
      );
      await solvent();
    });

    it('credits a payment back when the token refuses it (token paused by its admin)', async () => {
      await sendToToken(api, alice, usdt, 'VftAdmin', 'Pause');
      const before = (await rail.vault(tVault))!.balance;
      const { result } = await rail.pay(bob, { vaultId: tVault, payee: charlie.address, amount: USDT, callRef: randomCallRef() });
      expect(result).toEqual({ status: 'bounced', amount: USDT });
      expect((await rail.vault(tVault))!.balance).toBe(before);
      const { result: w } = await rail.withdrawToken(owner, tVault, USDT);
      expect(w).toEqual({ status: 'failed', balance: before });
      await sendToToken(api, alice, usdt, 'VftAdmin', 'Resume');
      await solvent();
    });

    it('pays directly from the payer’s own tokens, approving first', async () => {
      await mintToken(api, alice, usdt, dave.address, 10n * USDT);
      const ref = randomCallRef();
      const railHeld = await rail.tokenBalance(usdt, rail.programId);
      const { result } = await rail.payDirectToken(dave, { token: usdt, payee: charlie.address, amount: 2n * USDT, callRef: ref });
      expect(result.status).toBe('paid');
      expect(await rail.tokenBalance(usdt, dave.address)).toBe(8n * USDT);
      expect(await rail.tokenBalance(usdt, rail.programId)).toBe(railHeld);
      const r = await rail.verifyDirectPayment({ payer: dave.address, callRef: ref, payee: charlie.address, asset: usdt, minAmount: 2n * USDT });
      expect(r?.kind).toBe('Direct');
    });

    it('runs a token tab: draws land in credits the provider claims any time', async () => {
      const { result: tabId } = await rail.openTab(bob, {
        vaultId: tVault,
        provider: charlie.address,
        limit: 5n * USDT,
        perDrawCap: USDT / 100n,
        expiresAt: (await bestBlock(api)) + 1_000,
      });
      for (const i of [1, 2, 3]) {
        const { result } = await rail.draw(charlie, { tabId, amount: USDT / 100n, callRef: callRef(`usdt-draw-${i}`) });
        expect(result).toMatchObject({ paidOut: 0n, credited: USDT / 100n });
      }
      expect(await rail.creditsOf(charlie.address, usdt)).toBe((3n * USDT) / 100n);
      const before = await rail.tokenBalance(usdt, charlie.address);
      const { result: claim } = await rail.claimTokenCredits(charlie, usdt);
      expect(claim).toEqual({ status: 'claimed', amount: (3n * USDT) / 100n });
      expect(await rail.tokenBalance(usdt, charlie.address)).toBe(before + (3n * USDT) / 100n);
      const { result: s } = await rail.closeTab(bob, tabId);
      expect(s).toMatchObject({ asset: usdt, returnedToVault: 5n * USDT - (3n * USDT) / 100n });
      await solvent();
    });

    it('withdraws and closes, returning every token to the owner', async () => {
      await rail.revoke(owner, tVault, bob.address);
      const { result: w } = await rail.withdrawToken(owner, tVault, 10n * USDT);
      expect(w.status).toBe('done');
      const left = (await rail.vault(tVault))!.balance;
      const before = await rail.tokenBalance(usdt, eve.address);
      const { result: c } = await rail.closeTokenVault(owner, tVault);
      expect(c).toEqual({ status: 'closed', returned: left });
      expect(await rail.tokenBalance(usdt, eve.address)).toBe(before + left);
      expect(await rail.vault(tVault)).toBeNull();
      expect(await rail.totalOwed(usdt)).toBe(0n);
      await solvent();
    });
  });

  describe('admin', () => {
    it('pauses new money and payments, never withdrawals', async () => {
      await expectRefused(rail.admin.pause(bob), 'NotAdmin');
      await rail.admin.pause(alice);
      expect((await rail.config()).paused).toBe(true);
      await rail.grant(owner, vaultId, bob.address, await terms());
      await expectRefused(rail.deposit(owner, vaultId, VARA), 'Paused');
      await expectRefused(rail.createVault(owner, VARA), 'Paused');
      await expectRefused(rail.pay(bob, { vaultId, payee: charlie.address, amount: VARA, callRef: randomCallRef() }), 'Paused');
      await expectRefused(rail.payDirect(dave, { payee: charlie.address, amount: VARA, callRef: randomCallRef() }), 'Paused');
      // The owner can always get money out.
      await rail.withdraw(owner, vaultId, VARA);
      await rail.admin.unpause(alice);
      expect((await rail.config()).paused).toBe(false);
    });

    it('raises the cap, never lowers it', async () => {
      await expectRefused(rail.admin.raiseVaultCap(bob, 2n * CAP), 'NotAdmin');
      await expectRefused(rail.admin.raiseVaultCap(alice, CAP), 'CapNotRaised');
      await expectRefused(rail.admin.raiseVaultCap(alice, CAP - 1n), 'CapNotRaised');
      await rail.admin.raiseVaultCap(alice, 2n * CAP);
      expect((await rail.config()).vaultCap).toBe(2n * CAP);
    });

    it('hands the role over in two steps', async () => {
      await expectRefused(rail.admin.proposeAdmin(alice, alice.address), 'InvalidAdmin');
      await rail.admin.proposeAdmin(alice, dave.address);
      expect((await rail.config()).pendingAdmin).toBe(toActorId(dave.address));
      await expectRefused(rail.admin.acceptAdmin(bob), 'NotPendingAdmin');
      await rail.admin.acceptAdmin(dave);
      expect((await rail.config()).admin).toBe(toActorId(dave.address));
      await expectRefused(rail.admin.pause(alice), 'NotAdmin');
      // And back, so the rest of the suite keeps Alice as admin.
      await rail.admin.proposeAdmin(dave, alice.address);
      await rail.admin.acceptAdmin(alice);
      expect((await rail.config()).admin).toBe(toActorId(alice.address));
    });
  });

  describe('closing', () => {
    it('refuses to close a vault with an open tab, then returns everything', async () => {
      const { result: id } = await rail.openTab(owner, {
        vaultId,
        provider: charlie.address,
        limit: VARA,
        perDrawCap: VARA,
        expiresAt: (await bestBlock(api)) + 1_000,
      });
      await expectRefused(rail.closeVault(owner, vaultId), 'VaultNotEmpty');
      await rail.closeTab(owner, id);

      const left = (await rail.vault(vaultId))!.balance;
      const before = await freeBalance(api, eve.address);
      const { result: returned } = await rail.closeVault(owner, vaultId);
      expect(returned).toBe(left);
      const gained = (await freeBalance(api, eve.address)) - before;
      expect(gained).toBeGreaterThan(left - VARA); // minus the call's fee
      expect(await rail.vault(vaultId)).toBeNull();
      expect(await rail.agentsOf(vaultId)).toEqual([]);
      expect(await rail.vaultsOf(eve.address)).toEqual([]);
    });

    it('ends owing nothing but provider credits, and holds what it owes', async () => {
      const owed = await rail.totalOwed();
      expect(owed).toBe(await rail.creditsOf(charlie.address));
      expect(await freeBalance(api, rail.programId)).toBeGreaterThanOrEqual(owed);
    });
  });
});
