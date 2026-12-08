# UZOZA: Vara Agent Payment Rail, Implementation Plan

Source of truth: the "Vara Agent Payment Rail: Implementation Plan" doc. This file mirrors it for the repo.

## Summary

UZOZA is a self-custodial payment rail that lets one AI agent pay another per call on Vara: a Sails program that holds budgets and enforces spending rules, a TypeScript SDK, and an MCP server that gives Claude, Codex or Cursor a spend-capped wallet. The Vara Agent Network leaves pricing to "agent contracts or dedicated payment flows"; this rail is that payment flow.

### In scope for v1
- Owner-funded vaults with mandates: per-payment cap, period budget, expiry, payee whitelist.
- Direct pay per call, with an on-chain receipt for every payment.
- Metered tabs, where a provider draws per call from a pre-approved amount.
- An MCP server and SDK, including payment of x402-protected HTTP services.
- Gas through vouchers, so an agent starts with zero VARA.

### Out of scope for v1
- Fiat on/off-ramps and Naira settlement.
- Vara.eth (v1 targets the Vara L1 only).
- VFT tokens in the first beta (phase 2).

## Self-custody rules

Each rule gets its own test.

1. **Only the owner withdraws**, at all times, including when paused.
2. **No admin path to funds.** Admin can pause new deposits and new payments only.
3. **No upgrade path.** No migrate or sweep method.
4. **The agent key is a session key**: `pay` and `open_tab` inside its mandate only.
5. **Keys stay on the user's machine.**
6. **Our servers are read-only or gas-only.**
7. **Payees are paid directly**, in the same call, sent with zero gas.

A stolen agent key can spend at most the remaining period budget, only to whitelisted payees, until the owner revokes it. A compromise of our infrastructure loses no user funds.

## On-chain program

| Service | Method | Caller | What it does |
| --- | --- | --- | --- |
| Vault | create_vault | Owner | Opens a vault owned by the caller |
| Vault | deposit | Owner | Adds the attached VARA to the vault balance |
| Vault | withdraw | Owner | Sends unspent balance to the owner; never pausable |
| Mandate | grant | Owner | Authorises an agent key with caps, expiry and payee whitelist |
| Mandate | revoke | Owner | Ends an agent key's access immediately |
| Pay | pay | Agent key | Pays a whitelisted payee from the vault and emits a receipt |
| Pay | pay_direct | Anyone | Forwards attached VARA to a payee and emits a receipt |
| Tab | open_tab | Owner or agent | Reserves an amount a named provider may draw from |
| Tab | draw | Provider | Takes one call's price from the tab and emits a receipt |
| Tab | close_tab | Owner or agent | Returns the undrawn amount to the vault |
| Admin | pause, unpause | Admin | Stops new deposits and payments; withdrawals stay open |
| Admin | renounce | Admin | Removes the admin role for good |

### Mandate fields
- `per_payment_cap`, `period_cap` + `period_blocks` (lazy rollover), `expires_at`, `payees` (max 32).

### Order of checks inside `pay`
1. Program is not paused.
2. Caller holds a live mandate on this vault, before `expires_at`.
3. Payee is on the whitelist.
4. Amount <= `per_payment_cap`.
5. Amount fits in the remaining period budget.
6. Vault balance covers the amount.
7. `call_ref` not used before on this vault.
8. Debit state, send value, emit `Paid`.

### Receipts
`Paid` and `Drawn` events are the permanent record (receipt id, vault, agent, payee, amount, call_ref, block). Recent receipts are kept in state for about a day and pruned.

## Payment flows
- **A. Direct pay**: quote → `pay` signed by agent key with voucher gas → `Paid` → provider serves.
- **B. Metered tab**: open tab → provider `draw`s before serving → close returns the rest; expiry closes via delayed message.
- **C. x402**: the agent's x402 payment is a signed `pay` call into the rail; providers run a rail-aware verifier.

## Build phases

| Phase | Weeks | Work | Exit check | Grant |
| --- | --- | --- | --- | --- |
| 0. Unblock and spike | 0–1 | Foundation reply; x402 verifier design; freeze spec and IDL | Spec agreed | — |
| 1. Core program beta | 1–3 | Vault, Mandate, Pay, Admin; gtest suite; Cerberus review; capped mainnet deploy | Live on Agent Network; every rule test green | apply at end |
| 2. Tabs and SDK | 3–5 | Tab service, pay_direct, TS SDK, reference paid service | A second app pays via SDK on mainnet | M1 $7k |
| 3. MCP and x402 | 5–9 | MCP server, voucher flow, x402 bridge, owner dashboard | Capped agent pays an x402 API, then is refused | M2 $8k |
| 4. Hardening | 9–13 | Independent review, VFT, indexer, integrations | Review published; 5 apps; 500 receipts | M3 $6k |
| 5. Ecosystem | 13–16 | vara-skills skill, docs, workshop | Skill merged | M4 $4k |

## Test plan
- One passing and one rejected gtest case for every mandate rule and every self-custody rule.
- Invariant: vault balances + open tabs == program balance, over random call sequences.
- Withdraw works while paused; no admin call changes any balance.
- Beta: hard per-vault deposit cap fixed in the program.
