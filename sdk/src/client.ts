import { GearApi } from '@gear-js/api';
import type { Signer as InjectedSigner } from '@polkadot/api/types';
import type { IKeyringPair } from '@polkadot/types/types';
import { hexToU8a } from '@polkadot/util';
import { UzozaRailClient } from './generated/lib.js';
import { type Address, type Hex, toActorId } from './address.js';
import type { CallRef } from './call-ref.js';
import { UzozaError, errorFromReply } from './errors.js';
import * as v from './validate.js';
import { SignerQueue } from './queue.js';
import { decodeBool, decodeU256, encodeVftCall, u256, vftReplyBody } from './token.js';
import {
  type Asset,
  type ClaimOutcome,
  type TokenClose,
  type TokenMove,
  type DrawOutcome,
  type MandateStatus,
  type MandateTerms,
  type PayOutcome,
  type RailConfig,
  type Receipt,
  type Tab,
  type TabSettlement,
  type TxInfo,
  type TxResult,
  type Vault,
  big,
  num,
  fromAsset,
  toClaimOutcome,
  toTokenClose,
  toTokenMove,
  toConfig,
  toDrawOutcome,
  toMandateStatus,
  toPayOutcome,
  toReceipt,
  toSettlement,
  toTab,
  toVault,
} from './types.js';

/**
 * Deployed UZOZA rail programs. Mainnet is the capped beta deployed on
 * 2026-12-09 (block 38,380,156).
 */
export const PROGRAM_IDS = {
  mainnet: '0x355515b855d3c10af36ea28556ed936f0deb2caf6c8033c5352fccfdcee46039',
} as const satisfies Record<string, Hex>;

/** Public Vara RPC endpoints. */
export const ENDPOINTS = {
  mainnet: 'wss://rpc.vara.network',
  testnet: 'wss://testnet.vara.network',
  local: 'ws://127.0.0.1:9944',
} as const;

/**
 * Who signs a transaction. Either:
 * - a keyring pair, for an agent or server key held in this process; or
 * - an address plus a browser-wallet signer (SubWallet, Talisman, the
 *   polkadot.js extension), so the user's own wallet signs and the key
 *   never reaches the app.
 */
export type Signer = IKeyringPair | { address: Address; signer: InjectedSigner };

/** Options for any transaction. */
export interface TxOptions {
  /** Pay gas and fees from this voucher instead of the signer's balance. */
  voucher?: Hex;
  /** Extra gas on top of the estimate, in percent (default 10). Unused gas is refunded. */
  gasMarginPercent?: number;
  /**
   * When to resolve. `inBlock` (default) returns once the reply is in a
   * block. `finalized` also waits for that block to be final, which a
   * provider may want before delivering something valuable.
   */
  waitFor?: 'inBlock' | 'finalized';
  /** How long to wait for the reply, in milliseconds (default 120000). */
  timeoutMs?: number;
}

export interface ConnectOptions {
  /** The deployed rail program's id. */
  programId: Hex;
  /** An already-connected API, or an endpoint (default: mainnet). */
  api?: GearApi;
  endpoint?: string;
  /** Check that the program exists and answers as a UZOZA rail (default true). */
  verify?: boolean;
}

/** What `payOnce` returns. */
export interface PayOnceResult {
  outcome: PayOutcome;
  /** True when this `call_ref` had already been paid and the existing receipt was returned. */
  replayed: boolean;
  /** Where the payment landed; `null` when replayed. */
  tx: TxInfo | null;
}

/** Filters for `onReceipt`. All given fields must match. */
export interface ReceiptFilter {
  payee?: Address;
  vaultId?: number;
  agent?: Address;
  asset?: Asset;
}

/** Options for token deposits and direct token payments. */
export interface TokenTxOptions extends TxOptions {
  /**
   * Approve the rail first if its allowance is too small (default true).
   * That is one more signature, from the same signer.
   */
  approve?: boolean;
}

type Builder = any;

interface SendOptions extends TxOptions {
  value?: bigint;
}

const DEFAULT_TIMEOUT_MS = 120_000;

/**
 * The UZOZA rail.
 *
 * - Every argument is checked before any network call (`InvalidInput`).
 * - Every transaction is dry-run first. If the rail would refuse it, the call
 *   throws a `UzozaError` with `beforeSending: true`: nothing is signed or
 *   paid.
 * - Transactions from the same signer are sent one at a time, so parallel
 *   calls never clash on the account nonce.
 * - Waiting for a reply times out (`Timeout`) instead of hanging.
 *
 * Amounts are bigints in the smallest unit (see `VARA`, `parseVara`).
 */
export class Uzoza {
  readonly api: GearApi;
  readonly programId: Hex;
  private readonly client: UzozaRailClient;
  private readonly queue = new SignerQueue();

  constructor(api: GearApi, programId: Hex) {
    this.api = api;
    this.programId = v.address('programId', programId);
    this.client = new UzozaRailClient(api, this.programId);
  }

  /** Connects to a node and returns a rail client, checking the program by default. */
  static async connect(opts: ConnectOptions): Promise<Uzoza> {
    const programId = v.address('programId', opts.programId);
    const api = opts.api ?? (await GearApi.create({ providerAddress: opts.endpoint ?? ENDPOINTS.mainnet }));
    const rail = new Uzoza(api, programId);
    if (opts.verify !== false) {
      try {
        await rail.verifyProgram();
      } catch (e) {
        if (!opts.api) await api.disconnect();
        throw e;
      }
    }
    return rail;
  }

  /** Throws `Unavailable` unless the program is active and answers as a UZOZA rail. */
  async verifyProgram(): Promise<RailConfig> {
    if (!(await this.api.program.exists(this.programId))) {
      throw new UzozaError('Unavailable', `No active program at ${this.programId}`, true);
    }
    try {
      return await this.config();
    } catch (e) {
      throw new UzozaError('Unavailable', `${this.programId} does not answer as a UZOZA rail`, true, { cause: e });
    }
  }

  /** Closes the connection to the node. */
  async disconnect(): Promise<void> {
    await this.api.disconnect();
  }

  // --- Owner: vaults -------------------------------------------------------

  /** Opens a vault owned by the signer, funded with `amount`. Returns its id. */
  async createVault(owner: Signer, amount: bigint, opts?: TxOptions): Promise<TxResult<number>> {
    const value = v.amount('amount', amount);
    return this.send(() => this.client.vault.createVault(), owner, num, { ...opts, value });
  }

  /** Adds `amount` to a vault. Only its owner can deposit. Returns the new balance. */
  async deposit(owner: Signer, vaultId: number, amount: bigint, opts?: TxOptions): Promise<TxResult<bigint>> {
    const id = v.id('vaultId', vaultId);
    const value = v.amount('amount', amount);
    return this.send(() => this.client.vault.deposit(id), owner, big, { ...opts, value });
  }

  /** Sends `amount` back to the owner. Never blocked, even while paused. Returns the new balance. */
  async withdraw(owner: Signer, vaultId: number, amount: bigint, opts?: TxOptions): Promise<TxResult<bigint>> {
    const id = v.id('vaultId', vaultId);
    const a = v.amount('amount', amount);
    return this.send(() => this.client.vault.withdraw(id, a), owner, big, opts);
  }

  /**
   * Closes a vault with no open tabs or payments in flight, revokes its
   * mandates and returns everything to the owner. Returns the amount.
   */
  async closeVault(owner: Signer, vaultId: number, opts?: TxOptions): Promise<TxResult<bigint>> {
    const id = v.id('vaultId', vaultId);
    return this.send(() => this.client.vault.closeVault(id), owner, big, opts);
  }

  // --- Owner: token vaults (WUSDT, WUSDC) ------------------------------------

  /** Opens an empty vault for a registered `token`, owned by the signer. Returns its id. */
  async createTokenVault(owner: Signer, token: Address, opts?: TxOptions): Promise<TxResult<number>> {
    const t = v.address('token', token);
    return this.send(() => this.client.vault.createTokenVault(t), owner, num, opts);
  }

  /**
   * Pulls `amount` of the vault's token from the owner into the vault. By
   * default it first approves the rail if needed (an extra signature).
   * `failed` means the token refused (too little balance, or the token is
   * paused): nothing moved.
   */
  async depositToken(owner: Signer, vaultId: number, amount: bigint, opts: TokenTxOptions = {}): Promise<TxResult<TokenMove>> {
    const id = v.id('vaultId', vaultId);
    const a = v.amount('amount', amount);
    if (opts.approve !== false) {
      const vault = await this.vault(id);
      if (vault && vault.asset !== 'VARA') await this.ensureAllowance(owner, vault.asset, a, opts);
    }
    return this.send(() => this.client.vault.depositToken(id, a), owner, toTokenMove, opts);
  }

  /**
   * Creates a token vault and funds it: create, approve if needed, deposit.
   * Up to three signatures from the owner.
   */
  async openTokenVault(
    owner: Signer,
    token: Address,
    amount: bigint,
    opts: TokenTxOptions = {},
  ): Promise<{ vaultId: number; deposit: TokenMove }> {
    const { result: vaultId } = await this.createTokenVault(owner, token, opts);
    const { result: deposit } = await this.depositToken(owner, vaultId, amount, opts);
    return { vaultId, deposit };
  }

  /** Sends `amount` of a token vault's balance to the owner. Never paused by the rail. */
  async withdrawToken(owner: Signer, vaultId: number, amount: bigint, opts?: TxOptions): Promise<TxResult<TokenMove>> {
    const id = v.id('vaultId', vaultId);
    const a = v.amount('amount', amount);
    return this.send(() => this.client.vault.withdrawToken(id, a), owner, toTokenMove, opts);
  }

  /** Sends a token vault's whole balance to the owner and closes it. */
  async closeTokenVault(owner: Signer, vaultId: number, opts?: TxOptions): Promise<TxResult<TokenClose>> {
    const id = v.id('vaultId', vaultId);
    return this.send(() => this.client.vault.closeTokenVault(id), owner, toTokenClose, opts);
  }

  // --- Tokens themselves (Sails v1 VFT programs) -------------------------

  /** `who`'s balance of `token`, in its smallest unit. */
  async tokenBalance(token: Address, who: Address): Promise<bigint> {
    const t = v.address('token', token);
    const body = await this.queryToken(t, 'Vft', 'BalanceOf', hexToBytes(v.address('who', who)));
    return decodeU256(body);
  }

  /** How much of `owner`'s `token` the rail may pull. */
  async tokenAllowance(token: Address, owner: Address): Promise<bigint> {
    const t = v.address('token', token);
    const body = await this.queryToken(t, 'Vft', 'Allowance', hexToBytes(v.address('owner', owner)), hexToBytes(this.programId));
    return decodeU256(body);
  }

  /** Lets the rail pull up to `amount` of `token` from the signer (`Vft/Approve`). */
  async approveToken(owner: Signer, token: Address, amount: bigint, opts?: TxOptions): Promise<TxResult<boolean>> {
    const t = v.address('token', token);
    const a = v.amount('amount', amount);
    const payload = encodeVftCall('Vft', 'Approve', hexToBytes(this.programId), u256(a));
    return this.sendRaw(t, payload, owner, (reply) => {
      // `Approve` returns whether the allowance changed.
      const body = vftReplyBody('Vft', 'Approve', reply);
      return body ? decodeBool(body) : false;
    }, opts);
  }

  /** Approves the rail for at least `amount` unless it already is. */
  private async ensureAllowance(owner: Signer, token: Hex, amount: bigint, opts: TxOptions): Promise<void> {
    const from = v.signer(owner);
    if ((await this.tokenAllowance(token, from)) >= amount) return;
    await this.approveToken(owner, token, amount, opts);
  }

  private async queryToken(token: Hex, service: string, method: string, ...args: Uint8Array[]): Promise<Uint8Array> {
    const reply = await this.api.message.calculateReply({
      origin: ZERO,
      destination: token,
      payload: encodeVftCall(service, method, ...args),
      value: 0n,
      gasLimit: this.api.blockGasLimit.toBigInt(),
    });
    const err = errorFromReply(reply.code.toU8a(), reply.payload.toU8a(true), this.api.specVersion, true);
    if (err) throw err;
    const body = vftReplyBody(service, method, reply.payload.toU8a(true));
    if (!body) throw new UzozaError('Execution', `${token} did not answer ${service}/${method} as a VFT token`, true);
    return body;
  }

  // --- Owner: mandates -----------------------------------------------------

  /** Lets `agent` spend from the vault within `terms`. Replaces an existing mandate. */
  async grant(owner: Signer, vaultId: number, agent: Address, terms: MandateTerms, opts?: TxOptions): Promise<TxResult<void>> {
    const id = v.id('vaultId', vaultId);
    const a = v.address('agent', agent);
    if (!terms || !Array.isArray(terms.payees)) throw new UzozaError('InvalidInput', 'terms.payees must be an array of addresses', true);
    const t = {
      per_payment_cap: v.amount('terms.perPaymentCap', terms.perPaymentCap),
      period_cap: v.amount('terms.periodCap', terms.periodCap),
      period_blocks: v.u32('terms.periodBlocks', terms.periodBlocks),
      lifetime_cap: v.amount('terms.lifetimeCap', terms.lifetimeCap),
      expires_at: v.u32('terms.expiresAt', terms.expiresAt),
      payees: terms.payees.map((p, i) => v.address(`terms.payees[${i}]`, p)),
    };
    return this.send(() => this.client.mandate.grant(id, a, t), owner, () => undefined, opts);
  }

  /** Ends an agent's access at once and closes the tabs it opened. */
  async revoke(owner: Signer, vaultId: number, agent: Address, opts?: TxOptions): Promise<TxResult<void>> {
    const id = v.id('vaultId', vaultId);
    const a = v.address('agent', agent);
    return this.send(() => this.client.mandate.revoke(id, a), owner, () => undefined, opts);
  }

  // --- Agent: payments ---------------------------------------------------

  /**
   * Pays `amount` from a vault to a whitelisted payee, signed by an agent
   * key. Returns the receipt, or `bounced` if the payee refused the value
   * (then everything is credited back). For safe retries use `payOnce`.
   */
  async pay(
    agent: Signer,
    args: { vaultId: number; payee: Address; amount: bigint; callRef: CallRef },
    opts?: TxOptions,
  ): Promise<TxResult<PayOutcome>> {
    const id = v.id('vaultId', args?.vaultId);
    const payee = v.address('payee', args.payee);
    const a = v.amount('amount', args.amount);
    const r = v.ref('callRef', args.callRef);
    return this.send(() => this.client.pay.pay(id, payee, a, r), agent, toPayOutcome, opts);
  }

  /**
   * `pay`, safe to retry. If this `call_ref` was already paid from this vault
   * by this agent to this payee for this amount (say the agent crashed
   * before seeing the reply), it returns that receipt with
   * `replayed: true` instead of failing. A `call_ref` that is still in
   * flight, or was used for a different payment, still throws
   * `DuplicateCallRef`.
   */
  async payOnce(
    agent: Signer,
    args: { vaultId: number; payee: Address; amount: bigint; callRef: CallRef },
    opts?: TxOptions,
  ): Promise<PayOnceResult> {
    try {
      const { result, txHash, blockHash, msgId } = await this.pay(agent, args, opts);
      return { outcome: result, replayed: false, tx: { txHash, blockHash, msgId } };
    } catch (e) {
      if (!(e instanceof UzozaError) || e.code !== 'DuplicateCallRef') throw e;
      const receipt = await this.receiptFor(args.vaultId, args.callRef);
      const same =
        receipt &&
        receipt.kind === 'Pay' &&
        receipt.agent === toActorId(agent.address) &&
        receipt.payee === toActorId(args.payee) &&
        receipt.amount === args.amount;
      if (!same) throw e;
      return { outcome: { status: 'paid', receipt }, replayed: true, tx: null };
    }
  }

  /** Forwards `amount` from the signer to `payee` with a receipt. No vault needed. */
  async payDirect(
    payer: Signer,
    args: { payee: Address; amount: bigint; callRef: CallRef },
    opts?: TxOptions,
  ): Promise<TxResult<PayOutcome>> {
    const payee = v.address('payee', args?.payee);
    const value = v.amount('amount', args.amount);
    const r = v.ref('callRef', args.callRef);
    return this.send(() => this.client.pay.payDirect(payee, r), payer, toPayOutcome, { ...opts, value });
  }

  /**
   * Pays `amount` of a registered `token` straight from the signer to
   * `payee`, with a receipt. The rail never holds it. By default it first
   * approves the rail if needed (an extra signature). `bounced` means the
   * token refused: nothing moved.
   */
  async payDirectToken(
    payer: Signer,
    args: { token: Address; payee: Address; amount: bigint; callRef: CallRef },
    opts: TokenTxOptions = {},
  ): Promise<TxResult<PayOutcome>> {
    const token = v.address('token', args?.token);
    const payee = v.address('payee', args.payee);
    const a = v.amount('amount', args.amount);
    const r = v.ref('callRef', args.callRef);
    if (opts.approve !== false) await this.ensureAllowance(payer, token, a, opts);
    return this.send(() => this.client.pay.payDirectToken(token, payee, a, r), payer, toPayOutcome, opts);
  }

  // --- Tabs ----------------------------------------------------------------

  /**
   * Sets `limit` aside for one provider, who may then draw up to
   * `perDrawCap` per call until `expiresAt`. Signed by the owner or an agent
   * within its mandate. The tab closes itself at expiry. Returns the tab id.
   */
  async openTab(
    signer: Signer,
    args: { vaultId: number; provider: Address; limit: bigint; perDrawCap: bigint; expiresAt: number },
    opts?: TxOptions,
  ): Promise<TxResult<number>> {
    const id = v.id('vaultId', args?.vaultId);
    const provider = v.address('provider', args.provider);
    const limit = v.amount('limit', args.limit);
    const cap = v.amount('perDrawCap', args.perDrawCap);
    const exp = v.u32('expiresAt', args.expiresAt);
    return this.send(() => this.client.tab.openTab(id, provider, limit, cap, exp), signer, num, opts);
  }

  /** Provider: takes one call's price from a tab. */
  async draw(provider: Signer, args: { tabId: number; amount: bigint; callRef: CallRef }, opts?: TxOptions): Promise<TxResult<DrawOutcome>> {
    const id = v.id('tabId', args?.tabId);
    const a = v.amount('amount', args.amount);
    const r = v.ref('callRef', args.callRef);
    return this.send(() => this.client.tab.draw(id, a, r), provider, toDrawOutcome, opts);
  }

  /** Closes a tab: the undrawn part goes back to the vault, the drawn part to the provider. */
  async closeTab(signer: Signer, tabId: number, opts?: TxOptions): Promise<TxResult<TabSettlement>> {
    const id = v.id('tabId', tabId);
    return this.send(() => this.client.tab.closeTab(id), signer, toSettlement, opts);
  }

  /** Provider: pays out VARA credits left by closed tabs. Returns the amount paid. */
  async claimCredits(provider: Signer, opts?: TxOptions): Promise<TxResult<bigint>> {
    return this.send(() => this.client.tab.claimCredits(), provider, big, opts);
  }

  /**
   * Provider: sends all its credits in `token` (every token tab draw lands
   * there at once). `failed` means the token refused; the credits remain.
   */
  async claimTokenCredits(provider: Signer, token: Address, opts?: TxOptions): Promise<TxResult<ClaimOutcome>> {
    const t = v.address('token', token);
    return this.send(() => this.client.tab.claimTokenCredits(t), provider, toClaimOutcome, opts);
  }

  // --- Provider: verifying payments --------------------------------------

  /**
   * Checks that `callRef` was paid from `vaultId` to `payee` in `asset` for
   * at least `minAmount`. Returns the receipt, or `null` if there is no such
   * payment. Run this before serving a paid call. Always pass the asset you
   * price in: amounts in different assets are not comparable.
   *
   * Receipts are kept on-chain for about a day (`receiptRetentionBlocks`);
   * the `Paid` event is the permanent record.
   */
  async verifyPayment(args: {
    vaultId: number;
    callRef: CallRef;
    payee: Address;
    asset: Asset;
    minAmount: bigint;
  }): Promise<Receipt | null> {
    const payee = v.address('payee', args?.payee);
    const asset = v.asset('asset', args.asset);
    const min = v.amount('minAmount', args.minAmount);
    const r = await this.receiptFor(args.vaultId, args.callRef);
    return r && r.payee === payee && r.asset === asset && r.amount >= min ? r : null;
  }

  /** Like `verifyPayment`, for a `payDirect` payment from `payer`. */
  async verifyDirectPayment(args: {
    payer: Address;
    callRef: CallRef;
    payee: Address;
    asset: Asset;
    minAmount: bigint;
  }): Promise<Receipt | null> {
    const payee = v.address('payee', args?.payee);
    const asset = v.asset('asset', args.asset);
    const min = v.amount('minAmount', args.minAmount);
    const r = await this.directReceiptFor(args.payer, args.callRef);
    return r && r.payee === payee && r.asset === asset && r.amount >= min ? r : null;
  }

  /**
   * Calls `callback` for every new payment receipt (`pay`, `payDirect` and
   * tab draws) that matches `filter`, as soon as it is in a block. Returns a
   * function that stops listening.
   */
  async onReceipt(callback: (receipt: Receipt) => void, filter: ReceiptFilter = {}): Promise<() => void> {
    const payee = filter.payee === undefined ? undefined : v.address('filter.payee', filter.payee);
    const agent = filter.agent === undefined ? undefined : v.address('filter.agent', filter.agent);
    const vaultId = filter.vaultId === undefined ? undefined : v.id('filter.vaultId', filter.vaultId);
    const asset = filter.asset === undefined ? undefined : v.asset('filter.asset', filter.asset);
    const deliver = (raw: any) => {
      let r: Receipt;
      try {
        r = toReceipt(raw);
      } catch {
        return;
      }
      if (payee !== undefined && r.payee !== payee) return;
      if (agent !== undefined && r.agent !== agent) return;
      if (vaultId !== undefined && r.vaultId !== vaultId) return;
      if (asset !== undefined && r.asset !== asset) return;
      callback(r);
    };
    const offPaid = await this.client.pay.subscribeToPaidEvent((e: any) => deliver(Array.isArray(e) ? e[0] : e));
    const offDrawn = await this.client.tab.subscribeToDrawnEvent((e: any) => deliver(e.receipt));
    return () => {
      offPaid();
      offDrawn();
    };
  }

  // --- Queries (free, no signature) --------------------------------------

  async vault(vaultId: number): Promise<Vault | null> {
    const id = v.id('vaultId', vaultId);
    const res = await this.client.vault.vault(id).call();
    return res ? toVault(id, res) : null;
  }

  async vaultsOf(owner: Address): Promise<Vault[]> {
    const list = await this.client.vault.vaultsOf(v.address('owner', owner)).call();
    return (list as any[]).map(([id, x]) => toVault(id, x));
  }

  async mandate(vaultId: number, agent: Address): Promise<MandateStatus | null> {
    const id = v.id('vaultId', vaultId);
    const a = v.address('agent', agent);
    const m = await this.client.mandate.mandate(id, a).call();
    return m ? toMandateStatus(id, a, m) : null;
  }

  /** Vault ids where `agent` holds a mandate. */
  async mandatesOf(agent: Address): Promise<number[]> {
    return ((await this.client.mandate.mandatesOf(v.address('agent', agent)).call()) as any[]).map(num);
  }

  async agentsOf(vaultId: number): Promise<Hex[]> {
    return ((await this.client.mandate.agentsOf(v.id('vaultId', vaultId)).call()) as any[]).map((a) => toActorId(String(a)));
  }

  async receiptFor(vaultId: number, callRef: CallRef): Promise<Receipt | null> {
    const r = await this.client.pay.receiptFor(v.id('vaultId', vaultId), v.ref('callRef', callRef)).call();
    return r ? toReceipt(r) : null;
  }

  async directReceiptFor(payer: Address, callRef: CallRef): Promise<Receipt | null> {
    const r = await this.client.pay.directReceiptFor(v.address('payer', payer), v.ref('callRef', callRef)).call();
    return r ? toReceipt(r) : null;
  }

  /** The vault's most recent receipts, newest first (at most 100). */
  async recentReceipts(vaultId: number, limit = 20): Promise<Receipt[]> {
    const id = v.id('vaultId', vaultId);
    const n = v.u32('limit', limit);
    return ((await this.client.pay.recentReceipts(id, n).call()) as any[]).map(toReceipt);
  }

  async tab(tabId: number): Promise<Tab | null> {
    const id = v.id('tabId', tabId);
    const t = await this.client.tab.tab(id).call();
    return t ? toTab(id, t) : null;
  }

  async tabsOf(vaultId: number): Promise<Tab[]> {
    return ((await this.client.tab.tabsOf(v.id('vaultId', vaultId)).call()) as any[]).map(([id, t]) => toTab(id, t));
  }

  /** Open tabs where `provider` may draw. */
  async tabsOfProvider(provider: Address): Promise<Tab[]> {
    return ((await this.client.tab.tabsOfProvider(v.address('provider', provider)).call()) as any[]).map(([id, t]) => toTab(id, t));
  }

  /** What `provider` can claim in `asset` (default VARA). */
  async creditsOf(provider: Address, asset: Asset = 'VARA'): Promise<bigint> {
    const a = fromAsset(v.asset('asset', asset));
    return big(await this.client.tab.creditsOf(v.address('provider', provider), a).call());
  }

  async config(): Promise<RailConfig> {
    return toConfig(await this.client.admin.config().call());
  }

  /**
   * What the rail owes everyone in `asset` (default VARA). At rest it equals
   * the rail's balance of that asset.
   */
  async totalOwed(asset: Asset = 'VARA'): Promise<bigint> {
    return big(await this.client.admin.totalOwed(fromAsset(v.asset('asset', asset))).call());
  }

  /** The latest block number, for expiries. A block is about 3 seconds. */
  async blockNumber(): Promise<number> {
    const header = await this.api.rpc.chain.getHeader();
    return header.number.toNumber();
  }

  // --- Admin (pause, raise the cap, hand over, renounce) -----------------

  /** Admin calls. The admin can never move or freeze user funds. */
  get admin() {
    const a = this.client.admin;
    const done = () => undefined;
    return {
      pause: async (s: Signer, o?: TxOptions) => this.send(() => a.pause(), s, done, o),
      unpause: async (s: Signer, o?: TxOptions) => this.send(() => a.unpause(), s, done, o),
      raiseVaultCap: async (s: Signer, newCap: bigint, o?: TxOptions) => {
        const cap = v.amount('newCap', newCap);
        return this.send(() => a.raiseVaultCap(cap), s, done, o);
      },
      proposeAdmin: async (s: Signer, proposed: Address, o?: TxOptions) => {
        const p = v.address('proposed', proposed);
        return this.send(() => a.proposeAdmin(p), s, done, o);
      },
      acceptAdmin: async (s: Signer, o?: TxOptions) => this.send(() => a.acceptAdmin(), s, done, o),
      addToken: async (s: Signer, token: Address, vaultCap: bigint, o?: TxOptions) => {
        const t = v.address('token', token);
        const cap = v.amount('vaultCap', vaultCap);
        return this.send(() => a.addToken(t, cap), s, done, o);
      },
      raiseTokenCap: async (s: Signer, token: Address, newCap: bigint, o?: TxOptions) => {
        const t = v.address('token', token);
        const cap = v.amount('newCap', newCap);
        return this.send(() => a.raiseTokenCap(t, cap), s, done, o);
      },
      renounce: async (s: Signer, o?: TxOptions) => this.send(() => a.renounce(), s, done, o),
    };
  }

  // --- Sending -------------------------------------------------------------

  /** Dry-runs a call as `from` and throws the rail's error if it would fail. */
  private async check(builder: Builder, from: Hex, value: bigint): Promise<void> {
    let reply;
    try {
      reply = await this.api.message.calculateReply({
        origin: from,
        destination: this.programId,
        payload: messagePayload(builder),
        value,
        gasLimit: this.api.blockGasLimit.toBigInt(),
      });
    } catch (e) {
      throw new UzozaError('Execution', `Dry run failed: ${messageOf(e)}`, true, { cause: e });
    }
    const err = errorFromReply(reply.code.toU8a(), reply.payload.toU8a(true), this.api.specVersion, true);
    if (err) throw err;
  }

  private async send<T>(make: () => Builder, signer: Signer, decode: (x: any) => T, opts: SendOptions = {}): Promise<TxResult<T>> {
    const from = v.signer(signer);
    const value = opts.value ?? 0n;
    const margin = opts.gasMarginPercent ?? 10;
    if (!Number.isInteger(margin) || margin < 0 || margin > 100) {
      throw new UzozaError('InvalidInput', `gasMarginPercent must be an integer from 0 to 100, got ${margin}`, true);
    }
    if (opts.voucher !== undefined && !/^0x[0-9a-fA-F]{64}$/.test(opts.voucher)) {
      throw new UzozaError('InvalidInput', `voucher must be a 32-byte hex id, got ${opts.voucher}`, true);
    }
    const timeoutMs = opts.timeoutMs ?? DEFAULT_TIMEOUT_MS;

    return this.queue.run(from, async () => {
      const builder = make();
      await this.check(builder, from, value);

      if ('signer' in signer && signer.signer) builder.withAccount(signer.address, { signer: signer.signer });
      else builder.withAccount(signer as IKeyringPair);
      builder.withValue(value);
      try {
        await builder.calculateGas(true, margin);
      } catch (e) {
        throw new UzozaError('Execution', `Gas estimate failed: ${messageOf(e)}`, true, { cause: e });
      }
      if (opts.voucher) builder.withVoucher(opts.voucher);

      let sent: { msgId: Hex; blockHash: Hex; txHash: Hex; isFinalized: Promise<boolean> };
      try {
        sent = await builder.signAndSend();
      } catch (e) {
        throw submitError(e);
      }
      const info: TxInfo = { txHash: sent.txHash, blockHash: sent.blockHash, msgId: sent.msgId };

      const msg = await this.waitForReply(this.programId, sent.msgId, sent.blockHash, timeoutMs, info);
      const payload: Uint8Array = msg.payload.toU8a(true);
      const err = errorFromReply(msg.details.unwrap().code.toU8a(), payload, this.api.specVersion, false);
      if (err) throw new UzozaError(err.code, err.message.replace(/^[^:]+: /, ''), false, info);

      if (opts.waitFor === 'finalized') {
        await withTimeout(sent.isFinalized, timeoutMs, () => new UzozaError('Timeout', 'Block not finalized in time', false, info));
      }
      return { ...info, result: decode(builder.decodePayload(payload)) };
    });
  }

  /**
   * Sends a raw message to another program (a token) with the same
   * safeguards as rail calls: dry run first, per-signer queue, reply timeout,
   * typed errors.
   */
  private async sendRaw<T>(
    destination: Hex,
    payload: Hex,
    signer: Signer,
    decode: (reply: Uint8Array) => T,
    opts: TxOptions = {},
  ): Promise<TxResult<T>> {
    const from = v.signer(signer);
    const margin = opts.gasMarginPercent ?? 10;
    const timeoutMs = opts.timeoutMs ?? DEFAULT_TIMEOUT_MS;
    return this.queue.run(from, async () => {
      let dry;
      try {
        dry = await this.api.message.calculateReply({
          origin: from,
          destination,
          payload,
          value: 0n,
          gasLimit: this.api.blockGasLimit.toBigInt(),
        });
      } catch (e) {
        throw new UzozaError('Execution', `Dry run failed: ${messageOf(e)}`, true, { cause: e });
      }
      const dryErr = errorFromReply(dry.code.toU8a(), dry.payload.toU8a(true), this.api.specVersion, true);
      if (dryErr) throw dryErr;

      let gasLimit: bigint;
      try {
        const gas = await this.api.program.calculateGas.handle(from, destination, payload, 0, true);
        const min = BigInt(gas.min_limit.toString());
        gasLimit = min + (min * BigInt(margin)) / 100n;
      } catch (e) {
        throw new UzozaError('Execution', `Gas estimate failed: ${messageOf(e)}`, true, { cause: e });
      }
      let tx: any = this.api.message.send({ destination, payload, gasLimit, value: 0 });
      if (opts.voucher) tx = this.api.voucher.call(opts.voucher, { SendMessage: tx });

      let sent: { msgId: Hex; blockHash: Hex; txHash: Hex; isFinalized: Promise<boolean> };
      try {
        sent = await submitExtrinsic(this.api, tx, signer);
      } catch (e) {
        throw submitError(e);
      }
      const info: TxInfo = { txHash: sent.txHash, blockHash: sent.blockHash, msgId: sent.msgId };
      const msg = await this.waitForReply(destination, sent.msgId, sent.blockHash, timeoutMs, info);
      const reply: Uint8Array = msg.payload.toU8a(true);
      const err = errorFromReply(msg.details.unwrap().code.toU8a(), reply, this.api.specVersion, false);
      if (err) throw new UzozaError(err.code, err.message.replace(/^[^:]+: /, ''), false, info);
      if (opts.waitFor === 'finalized') {
        await withTimeout(sent.isFinalized, timeoutMs, () => new UzozaError('Timeout', 'Block not finalized in time', false, info));
      }
      return { ...info, result: decode(reply) };
    });
  }

  /** Waits for `source`'s reply to `msgId`, from the transaction's block on. */
  private waitForReply(source: Hex, msgId: Hex, blockHash: Hex, timeoutMs: number, info: TxInfo): Promise<any> {
    return new Promise((resolve, reject) => {
      let done = false;
      let unsub: (() => void) | undefined;
      const finish = (f: () => void) => {
        if (done) return;
        done = true;
        clearTimeout(timer);
        unsub?.();
        f();
      };
      const timer = setTimeout(
        () => finish(() => reject(new UzozaError('Timeout', `No reply to ${msgId} within ${timeoutMs} ms; it may still land`, false, info))),
        timeoutMs,
      );
      Promise.resolve(
        this.api.gearEvents.subscribeToGearEvent(
          'UserMessageSent',
          (event: any) => {
            const m = event.data.message;
            if (!m.source.eq(source) || !m.details.isSome) return;
            if (m.details.unwrap().to.toHex() !== msgId) return;
            finish(() => resolve(m));
          },
          blockHash,
        ),
      )
        .then((u: any) => {
          if (done) u();
          else unsub = u;
        })
        .catch((e: unknown) =>
          finish(() => reject(new UzozaError('Timeout', `Lost the reply subscription: ${messageOf(e)}`, false, { ...info, cause: e }))),
        );
    });
  }
}

/**
 * The encoded message of a `send_message` transaction. sails-js's
 * `builder.payload` returns the extrinsic's first argument, which for
 * `send_message` is the destination, not the message.
 */
function messagePayload(builder: Builder): Hex {
  const tx = builder.extrinsic;
  if (tx.method.method !== 'sendMessage') throw new Error(`Unexpected extrinsic ${tx.method.method}`);
  return tx.args[1].toHex();
}

const ZERO = `0x${'00'.repeat(32)}` as Hex;

function hexToBytes(h: Hex): Uint8Array {
  return hexToU8a(h);
}

/**
 * Signs and submits an extrinsic, resolving once it is in a block with the
 * id of the message it queued.
 */
function submitExtrinsic(
  api: GearApi,
  tx: any,
  signer: Signer,
): Promise<{ msgId: Hex; blockHash: Hex; txHash: Hex; isFinalized: Promise<boolean> }> {
  let resolveFinalized: (v: boolean) => void = () => undefined;
  const isFinalized = new Promise<boolean>((res) => {
    resolveFinalized = res;
  });
  return new Promise((resolve, reject) => {
    const account = 'signer' in signer && signer.signer ? signer.address : (signer as IKeyringPair);
    const options = 'signer' in signer && signer.signer ? { signer: signer.signer } : {};
    tx.signAndSend(account, options, ({ events, status }: any) => {
      if (status.isInBlock) {
        let msgId: Hex | undefined;
        for (const { event } of events) {
          if (event.section === 'gear' && event.method === 'MessageQueued') msgId = event.data.id.toHex();
          else if (event.method === 'ExtrinsicFailed') reject(api.getExtrinsicFailedError(event));
          else if (event.method === 'ExtrinsicSuccess') {
            if (!msgId) return reject(new Error('No message was queued'));
            resolve({ msgId, blockHash: status.asInBlock.toHex(), txHash: tx.hash.toHex(), isFinalized });
          }
        }
      } else if (status.isFinalized) {
        resolveFinalized(true);
      }
    }).catch((e: unknown) => reject(e));
  });
}

function messageOf(e: unknown): string {
  if (e instanceof Error) return e.message;
  if (typeof e === 'string') return e;
  try {
    return JSON.stringify(e);
  } catch {
    return String(e);
  }
}

/** Maps a failure to submit (wallet refusal, fees, invalid tx) to a typed error. */
export function submitError(e: unknown): UzozaError {
  const text = messageOf(e);
  if (/cancel|reject|denied|declined/i.test(text)) {
    return new UzozaError('Rejected', `The signer declined: ${text}`, true, { cause: e });
  }
  if (/1010|pay some fees|balance too low|Inability/i.test(text)) {
    return new UzozaError('TxFailed', `Not enough VARA (or voucher balance) for fees: ${text}`, true, { cause: e });
  }
  return new UzozaError('TxFailed', text, false, { cause: e });
}

function withTimeout<T>(p: Promise<T>, ms: number, onTimeout: () => Error): Promise<T> {
  return new Promise((resolve, reject) => {
    const t = setTimeout(() => reject(onTimeout()), ms);
    p.then(
      (x) => {
        clearTimeout(t);
        resolve(x);
      },
      (e) => {
        clearTimeout(t);
        reject(e);
      },
    );
  });
}

export { UzozaError };
