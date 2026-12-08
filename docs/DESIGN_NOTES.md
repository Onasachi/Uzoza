# Design notes

Decisions made while building, and findings that answer open questions in the plan.

## Minimum payment is the existential deposit (1 VARA)

The plan asked: "Test a payment under 1 VARA to an address that does not exist yet."

Gear refuses any message whose value is between 0 and the existential deposit
(`MessageError::InsufficientValue`, code 307), whatever the destination. So every
value transfer the rail makes, whether a `pay`, `pay_direct`, `withdraw` or tab
draw, must be 0 or at least 1 VARA. A payment of exactly 1 VARA to an account
that has never existed works: the transfer creates it (`pay_to_fresh_account_at_existential_deposit`).

The program checks this up front and returns `BelowExistentialDeposit` instead of
letting the runtime fail.

Consequence: per-call prices under 1 VARA can't be pushed one call at a time.
Metered tabs (phase 2) are where sub-ED pricing belongs. A provider draws many small
amounts, and value moves only once the accrued amount reaches ED, or when the tab closes.

## Payees should be user accounts in v1

`pay` sends value with zero gas, so Vara credits a user account at once and skips
the mailbox (self-custody rule 7). If the payee is a program, a zero-gas message
can't execute, and the value comes back to the rail in an error reply. v1 does
not yet re-credit such refunds to the vault. Owners should whitelist user
accounts only. Provider programs that charge through attached value need the
`pay_and_call` flow listed under "Still to check" in the plan.

## Receipts and replay window

Receipts and their `call_ref`s stay in state for `RECEIPT_RETENTION_BLOCKS`
(28,800 blocks, about a day at 3 s) and at most `MAX_RETAINED_RECEIPTS` (20,000).
Replay protection covers that window. Quotes are valid for minutes, so a
`call_ref` older than a day has no value to replay. The `Paid` event is the
permanent record.

Scope: vault payments are unique per vault. `pay_direct` payments are unique per
payer.

## Beta deposit cap

`vault_cap` is a constructor argument, fixed at deploy with no setter. Raising
it means deploying a new program, just as the plan specifies.

## Naming in the IDL

The data types are `VaultInfo` and `MandateRecord`, because a type with the
same name as a service (`Vault`, `Mandate`) clashes in the generated client.
