import type { Hex } from './address.js';

/**
 * What a vault holds: `'VARA'`, or a registered token's program id (for
 * example `TOKENS.mainnet.WUSDT`). Every amount on a vault, its mandates,
 * tabs and receipts is in this asset's smallest unit.
 */
export type Asset = 'VARA' | Hex;

/** One owner's pot of one asset. Amounts are in the asset's smallest unit. */
export interface Vault {
  id: number;
  owner: Hex;
  asset: Asset;
  /** Free balance agents can spend. */
  balance: bigint;
  /** Set aside for open tabs. */
  reserved: bigint;
  /** Sent to payees, waiting for their reply. */
  inFlight: bigint;
  /** Token deposits requested but not yet confirmed by the token. */
  pendingIn: bigint;
}

/** The limits an owner gives an agent key. Amounts in the smallest unit. */
export interface MandateTerms {
  /** Most the agent may pay in one payment. */
  perPaymentCap: bigint;
  /** Most the agent may pay per period. */
  periodCap: bigint;
  /** Period length in blocks (a Vara block is about 3 seconds). */
  periodBlocks: number;
  /** Most the agent may pay over the mandate's life. */
  lifetimeCap: bigint;
  /** Block number after which the mandate stops working. */
  expiresAt: number;
  /** The only accounts the agent may pay (at most 32). */
  payees: string[];
}

/** A mandate with what is left of its budgets. */
export interface MandateStatus {
  vaultId: number;
  agent: Hex;
  terms: Omit<MandateTerms, 'payees'> & { payees: Hex[] };
  periodStart: number;
  spentInPeriod: bigint;
  spentTotal: bigint;
  remainingInPeriod: bigint;
  remainingLifetime: bigint;
  periodEndsAt: number;
  expired: boolean;
}

export type ReceiptKind = 'Pay' | 'Direct' | 'Draw';

/** The on-chain record of one payment. */
export interface Receipt {
  id: bigint;
  kind: ReceiptKind;
  /** What was paid. Check it as well as the amount. */
  asset: Asset;
  /** `null` for `payDirect`. */
  vaultId: number | null;
  /** Set for tab draws. */
  tabId: number | null;
  /** Who signed: the agent key, the direct payer, or the provider for draws. */
  agent: Hex;
  payee: Hex;
  amount: bigint;
  callRef: Hex;
  block: number;
}

/**
 * What happened to a payment. `bounced` means the payee did not accept the
 * value and everything was credited back; the `callRef` can be used again.
 */
export type PayOutcome =
  | { status: 'paid'; receipt: Receipt }
  | { status: 'bounced'; amount: bigint }
  /**
   * The reply has not arrived yet. The rail settles the payment the moment
   * it does (check `receiptFor` later); the `callRef` stays used until then.
   */
  | { status: 'pending' };

export interface Tab {
  id: number;
  vaultId: number;
  asset: Asset;
  opener: Hex;
  provider: Hex;
  limit: bigint;
  perDrawCap: bigint;
  drawn: bigint;
  paid: bigint;
  openedAt: number;
  expiresAt: number;
  autoClose: boolean;
}

export interface DrawOutcome {
  receipt: Receipt;
  /** VARA: paid out to the provider in this reply. */
  paidOut: bigint;
  /** Tokens: added to the provider's token credits by this draw. */
  credited: bigint;
  /** VARA: drawn but not yet paid out (below 1 VARA so far). */
  unsettled: bigint;
  /** What is left of the tab's limit. */
  remaining: bigint;
}

export interface TabSettlement {
  tabId: number;
  vaultId: number;
  asset: Asset;
  provider: Hex;
  drawn: bigint;
  returnedToVault: bigint;
  paidToProvider: bigint;
  creditedToProvider: bigint;
}

export interface RailConfig {
  admin: Hex | null;
  pendingAdmin: Hex | null;
  paused: boolean;
  /** Per-vault cap for VARA vaults. */
  vaultCap: bigint;
  /** Accepted tokens and their per-vault caps. */
  tokens: { token: Hex; vaultCap: bigint }[];
  maxPayees: number;
  maxVaultsPerOwner: number;
  maxAgentsPerVault: number;
  maxReceiptsPerVault: number;
  maxOpenTabsPerVault: number;
  receiptRetentionBlocks: number;
}

/** What a token deposit or withdrawal did. `failed`: the token refused; nothing moved. */
export type TokenMove =
  | { status: 'done' | 'failed'; balance: bigint }
  /** The token has not answered yet; the rail settles it when it does. */
  | { status: 'pending' };

/** What `closeTokenVault` did. */
export type TokenClose =
  | { status: 'closed'; returned: bigint }
  /** The balance was sent but a deposit arrived meanwhile; the vault stays open. */
  | { status: 'emptied'; returned: bigint }
  | { status: 'failed'; balance: bigint }
  | { status: 'pending' };

/** What `claimTokenCredits` did. `failed`: the token refused; the credits remain. */
export type ClaimOutcome = { status: 'claimed' | 'failed'; amount: bigint } | { status: 'pending' };

/** Where a sent transaction landed. */
export interface TxInfo {
  txHash: Hex;
  blockHash: Hex;
  msgId: Hex;
}

/** A transaction's decoded result together with where it landed. */
export type TxResult<T> = TxInfo & { result: T };

// --- Mapping from the generated client's JSON form ---------------------
//
// sails-js decodes structs with polkadot's `toJSON`, which gives u64 and
// u128 as hex strings and u32 as numbers. These helpers turn every field
// into an exact bigint or number.

type Json = any;

export const big = (v: Json): bigint => BigInt(v);
export const num = (v: Json): number => Number(BigInt(v));
export const hex = (v: Json): Hex => String(v).toLowerCase() as Hex;
const opt = <T>(v: Json, f: (x: Json) => T): T | null => (v === null || v === undefined ? null : f(v));

/** Reads an enum's JSON form, whatever the case of its variant key. */
export function variant(v: Json): [string, Json] {
  if (typeof v === 'string') return [v.toLowerCase(), null];
  const [key] = Object.keys(v);
  if (key === undefined) throw new Error('Empty enum value');
  return [key.toLowerCase(), v[key]];
}

/** Reads the program's `Asset` enum. */
export function toAsset(v: Json): Asset {
  const [key, inner] = variant(v);
  if (key === 'vara') return 'VARA';
  if (key === 'token') return hex(inner);
  throw new Error(`Unknown Asset: ${JSON.stringify(v)}`);
}

/** Writes an `Asset` in the shape the generated client encodes. */
export function fromAsset(a: Asset): { Vara: null } | { Token: Hex } {
  return a === 'VARA' ? { Vara: null } : { Token: a };
}

export function toVault(id: Json, v: Json): Vault {
  return {
    id: num(id),
    owner: hex(v.owner),
    asset: toAsset(v.asset),
    balance: big(v.balance),
    reserved: big(v.reserved),
    inFlight: big(v.in_flight),
    pendingIn: big(v.pending_in),
  };
}

export function toTokenMove(v: Json): TokenMove {
  const [key, inner] = variant(v);
  if (key === 'pending') return { status: 'pending' };
  if (key !== 'done' && key !== 'failed') throw new Error(`Unknown TokenMove: ${JSON.stringify(v)}`);
  return { status: key, balance: big(inner.balance) };
}

export function toTokenClose(v: Json): TokenClose {
  const [key, inner] = variant(v);
  if (key === 'closed' || key === 'emptied') return { status: key, returned: big(inner.returned) };
  if (key === 'failed') return { status: 'failed', balance: big(inner.balance) };
  if (key === 'pending') return { status: 'pending' };
  throw new Error(`Unknown TokenClose: ${JSON.stringify(v)}`);
}

export function toClaimOutcome(v: Json): ClaimOutcome {
  const [key, inner] = variant(v);
  if (key === 'pending') return { status: 'pending' };
  if (key !== 'claimed' && key !== 'failed') throw new Error(`Unknown ClaimOutcome: ${JSON.stringify(v)}`);
  return { status: key, amount: big(inner.amount) };
}

export function toReceipt(r: Json): Receipt {
  const [kind] = variant(r.kind);
  return {
    id: big(r.id),
    kind: (kind.charAt(0).toUpperCase() + kind.slice(1)) as ReceiptKind,
    asset: toAsset(r.asset),
    vaultId: opt(r.vault_id, num),
    tabId: opt(r.tab_id, num),
    agent: hex(r.agent),
    payee: hex(r.payee),
    amount: big(r.amount),
    callRef: hex(r.call_ref),
    block: num(r.block),
  };
}

export function toPayOutcome(v: Json): PayOutcome {
  const [key, inner] = variant(v);
  if (key === 'paid') return { status: 'paid', receipt: toReceipt(Array.isArray(inner) ? inner[0] : inner) };
  if (key === 'bounced') return { status: 'bounced', amount: big(inner.amount ?? inner) };
  if (key === 'pending') return { status: 'pending' };
  throw new Error(`Unknown PayOutcome: ${JSON.stringify(v)}`);
}

export function toMandateStatus(vaultId: number, agent: Hex, s: Json): MandateStatus {
  const m = s.mandate;
  return {
    vaultId,
    agent,
    terms: {
      perPaymentCap: big(m.per_payment_cap),
      periodCap: big(m.period_cap),
      periodBlocks: num(m.period_blocks),
      lifetimeCap: big(m.lifetime_cap),
      expiresAt: num(m.expires_at),
      payees: (m.payees as Json[]).map(hex),
    },
    periodStart: num(m.period_start),
    spentInPeriod: big(m.spent_in_period),
    spentTotal: big(m.spent_total),
    remainingInPeriod: big(s.remaining_in_period),
    remainingLifetime: big(s.remaining_lifetime),
    periodEndsAt: num(s.period_ends_at),
    expired: Boolean(s.expired),
  };
}

export function toTab(id: Json, t: Json): Tab {
  return {
    id: num(id),
    vaultId: num(t.vault_id),
    asset: toAsset(t.asset),
    opener: hex(t.opener),
    provider: hex(t.provider),
    limit: big(t.limit),
    perDrawCap: big(t.per_draw_cap),
    drawn: big(t.drawn),
    paid: big(t.paid),
    openedAt: num(t.opened_at),
    expiresAt: num(t.expires_at),
    autoClose: Boolean(t.auto_close),
  };
}

export function toDrawOutcome(d: Json): DrawOutcome {
  return {
    receipt: toReceipt(d.receipt),
    paidOut: big(d.paid_out),
    credited: big(d.credited),
    unsettled: big(d.unsettled),
    remaining: big(d.remaining),
  };
}

export function toSettlement(s: Json): TabSettlement {
  return {
    tabId: num(s.tab_id),
    vaultId: num(s.vault_id),
    asset: toAsset(s.asset),
    provider: hex(s.provider),
    drawn: big(s.drawn),
    returnedToVault: big(s.returned_to_vault),
    paidToProvider: big(s.paid_to_provider),
    creditedToProvider: big(s.credited_to_provider),
  };
}

export function toConfig(c: Json): RailConfig {
  return {
    admin: opt(c.admin, hex),
    pendingAdmin: opt(c.pending_admin, hex),
    paused: Boolean(c.paused),
    vaultCap: big(c.vault_cap),
    tokens: (c.tokens as Json[]).map((t) => ({ token: hex(t.token), vaultCap: big(t.vault_cap) })),
    maxPayees: num(c.max_payees),
    maxVaultsPerOwner: num(c.max_vaults_per_owner),
    maxAgentsPerVault: num(c.max_agents_per_vault),
    maxReceiptsPerVault: num(c.max_receipts_per_vault),
    maxOpenTabsPerVault: num(c.max_open_tabs_per_vault),
    receiptRetentionBlocks: num(c.receipt_retention_blocks),
  };
}
