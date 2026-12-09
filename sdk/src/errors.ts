import { SailsMessageHeader } from 'sails-js/parser';
import * as gear from '@gear-js/api';
import { u8aToHex, u8aToString } from '@polkadot/util';

/**
 * Every business error the rail returns, in the program's order (the order
 * is the wire encoding). A call that fails with one of these changed
 * nothing and moved no value.
 */
export const RAIL_ERRORS = {
  Paused: 'The program is paused: new deposits and payments are refused.',
  VaultNotFound: 'No vault with this id.',
  NotVaultOwner: 'Caller is not the owner of this vault.',
  ZeroAmount: 'The call needs a non-zero amount (or attached value).',
  VaultCapExceeded: 'The deposit would take the vault above the per-vault cap.',
  InsufficientBalance: "The vault's free balance does not cover the amount.",
  BelowExistentialDeposit: 'A value transfer must be zero or at least the existential deposit.',
  NotAdmin: 'Caller is not the admin, or the admin role was renounced.',
  TransferFailed: 'The runtime refused to send the value.',
  MandateNotFound: 'No mandate for this agent on this vault.',
  MandateExpired: "The mandate's expiry block has passed.",
  InvalidMandate:
    'The mandate terms are malformed: a zero cap or period, an expiry in the past, a per-payment cap above the period or lifetime cap, or no payees / too many payees.',
  PayeeNotAllowed: "The payee is not on the mandate's whitelist.",
  PerPaymentCapExceeded: "The amount is above the mandate's per-payment cap.",
  PeriodBudgetExceeded: 'The amount does not fit in what is left of the period budget.',
  DuplicateCallRef: 'This call_ref was already used on this vault (or by this payer).',
  OwnerCannotBeAgent: 'The vault owner cannot also be an agent on their own vault.',
  UnexpectedValue: 'Value was attached to a call that does not take value.',
  Overflow: 'Arithmetic overflow.',
  TooManyVaults: 'The owner already holds the maximum number of vaults.',
  TooManyAgents: 'The vault already has the maximum number of agents.',
  InvalidAgent: 'The agent is the zero address or the rail program itself.',
  InvalidPayee: 'A payee is the zero address or the rail program itself.',
  LifetimeCapExceeded: "The amount does not fit in what is left of the mandate's lifetime cap.",
  VaultNotEmpty: 'The vault still holds funds, open tabs or payments in flight.',
  TabNotFound: 'No open tab with this id.',
  NotTabProvider: "Only the tab's provider can draw from it.",
  TabExpired: "The tab's expiry block has passed; it can only be closed.",
  InvalidTab:
    "The tab terms are malformed: a zero limit or per-draw cap, a per-draw cap above the limit or the mandate's per-payment cap, or an expiry in the past or after the mandate's.",
  PerDrawCapExceeded: "The draw is above the tab's per-draw cap.",
  TabLimitExceeded: 'The draw does not fit in what is left of the tab.',
  TooManyTabs: 'The vault already has the maximum number of open tabs.',
  TabCloseNotAllowed:
    'Only the vault owner, the agent that opened the tab or its provider can close it before it expires; after that, anyone can.',
  NoCredits: 'There are no credits to claim.',
  NotPendingAdmin: 'The caller is not the proposed admin.',
  InvalidAdmin: 'The proposed admin is the zero address, the rail itself, or the current admin.',
  CapNotRaised: 'The new deposit cap is not above the current one. The cap can only go up.',
  WrongAsset: 'The call is for a different asset than the vault holds (a VARA call on a token vault, or the reverse).',
  TokenNotAllowed: "The token is not in the rail's registry.",
  TokenAlreadyAdded: 'The token is already in the registry.',
  TooManyTokens: 'The registry already holds the maximum number of tokens.',
} as const;

export type RailErrorCode = keyof typeof RAIL_ERRORS;

const CODES = Object.keys(RAIL_ERRORS) as RailErrorCode[];

// @gear-js/api 0.45 exports ReplyCode at runtime but not in its typings.
interface Explained {
  readonly explanation: string;
}
interface ReplyCodeLike {
  readonly isSuccess: boolean;
  readonly isError: boolean;
  readonly asString: string;
  readonly errorReason: Explained & {
    readonly isExecution: boolean;
    readonly executionReason: Explained & { readonly isUserspacePanic: boolean };
    readonly isUnavailableActor: boolean;
    readonly unavailableActorReason: Explained;
  };
}
const ReplyCode = (gear as unknown as { ReplyCode: new (code: Uint8Array, specVersion?: number) => ReplyCodeLike })
  .ReplyCode;

/** Failures that are not the rail's business errors. */
export type SdkErrorCode =
  /** The program stopped with a message (see `message`). */
  | 'Panic'
  /** The message failed for a runtime reason, such as running out of gas. */
  | 'Execution'
  /** No active UZOZA rail at this program id. */
  | 'Unavailable'
  /** An argument is malformed. Nothing was sent. */
  | 'InvalidInput'
  /** The signer (a wallet, usually the user) declined to sign. */
  | 'Rejected'
  /** The transaction was not accepted or failed on-chain, for example for lack of VARA for fees. */
  | 'TxFailed'
  /**
   * The transaction was sent but no reply arrived in time. It may still
   * land: check `details.msgId`, or the receipt for its `call_ref`.
   */
  | 'Timeout';

export interface UzozaErrorDetails {
  txHash?: string;
  blockHash?: string;
  msgId?: string;
  cause?: unknown;
}

/**
 * A failed rail call.
 *
 * `code` is one of the program's `RailError` names when the rail refused
 * the call; nothing changed and no value moved. Otherwise it is an
 * `SdkErrorCode`.
 *
 * `beforeSending` is true when the error was caught before anything was
 * signed (by input checks or the dry run), so no fee was paid and nothing
 * can land later.
 */
export class UzozaError extends Error {
  readonly code: RailErrorCode | SdkErrorCode;
  readonly beforeSending: boolean;
  readonly details: UzozaErrorDetails;

  constructor(code: UzozaError['code'], message: string, beforeSending: boolean, details: UzozaErrorDetails = {}) {
    super(`${code}: ${message}`);
    this.name = 'UzozaError';
    this.code = code;
    this.beforeSending = beforeSending;
    this.details = details;
  }

  /** True when the rail refused the call with a business error. */
  get isRailError(): boolean {
    return this.code in RAIL_ERRORS;
  }
}

/**
 * Decodes the payload of a failed call. The rail reports a business error
 * by panicking with a Sails header followed by the SCALE-encoded
 * `RailError`, whose first byte is the variant index.
 */
export function decodeRailError(payload: Uint8Array): RailErrorCode | null {
  try {
    const { offset } = SailsMessageHeader.tryReadBytes(payload);
    if (payload.length !== offset + 1) return null;
    return CODES[payload[offset]!] ?? null;
  } catch {
    return null;
  }
}

/**
 * Turns a reply code and payload into a `UzozaError`, or `null` when the
 * reply is a success.
 */
export function errorFromReply(
  code: Uint8Array,
  payload: Uint8Array,
  specVersion: number | undefined,
  beforeSending: boolean,
): UzozaError | null {
  const reply = new ReplyCode(code, specVersion);
  if (reply.isSuccess) return null;
  if (!reply.isError) return new UzozaError('Execution', `Unknown reply code ${reply.asString}`, beforeSending);
  const reason = reply.errorReason;
  if (reason.isExecution) {
    if (reason.executionReason.isUserspacePanic) {
      const rail = decodeRailError(payload);
      if (rail) return new UzozaError(rail, RAIL_ERRORS[rail], beforeSending);
      return new UzozaError('Panic', panicText(payload), beforeSending);
    }
    return new UzozaError('Execution', reason.executionReason.explanation, beforeSending);
  }
  if (reason.isUnavailableActor) {
    return new UzozaError('Unavailable', reason.unavailableActorReason.explanation, beforeSending);
  }
  return new UzozaError('Execution', reason.explanation, beforeSending);
}

function panicText(payload: Uint8Array): string {
  const text = u8aToString(payload);
  // Show printable panic messages; fall back to hex for binary payloads.
  return /^[\x20-\x7e\n\t]*$/.test(text) && text.length > 0
    ? text
    : u8aToHex(payload);
}
