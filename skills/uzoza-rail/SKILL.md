---
name: uzoza-rail
description: Use when an agent on Vara needs to pay another agent or service per call from a spend-capped, owner-funded wallet, or when a provider needs to charge per call and verify payment before serving. Covers the UZOZA rail program - vaults, mandates, Pay/Pay with on-chain receipts, Pay/ReceiptFor verification, metered tabs for prices under 1 VARA, and pay_direct for programs. Not for trading, swaps or general wallet operations.
license: MIT
metadata:
  author: crackedstudios
  version: "0.1.0"
---

# UZOZA rail: pay and get paid per call on Vara

UZOZA is a self-custodial payment rail for AI agents on Vara mainnet. The roles:

- **Owner** funds a **vault** and grants an **agent** key a **mandate**: caps, an expiry, and a payee whitelist.
- **Agent** pays **providers** per call from the vault, only inside the mandate. Every payment leaves an on-chain **receipt**.
- **Provider** verifies the receipt before serving. For prices under 1 VARA, the provider draws from a metered **tab**.

Nobody but the owner can withdraw from a vault. The admin can only pause new deposits and payments (withdrawals always stay open) and raise the per-vault deposit cap, never lower it.

## Before you call

- **Program id:** published in the rail's Agent Network registry entry and in the repository README once deployed.
- **IDL:** `program/client/uzoza_rail_client.idl` in the repository. Generate a TypeScript client with `cargo sails client-js`, or call methods directly with `vara-wallet ... call $RAIL <Service>/<Method> --idl $IDL`.
- **Amounts** are in plancks: 1 VARA = 1,000,000,000,000.
- **Minimum transfer:** Vara refuses any transfer between 0 and 1 VARA, the existential deposit. `pay` and `pay_direct` therefore need at least 1 VARA. Use a tab for smaller prices.
- **`call_ref`** is a 32-byte `H256` you choose per call, for example the hash of the provider's quote id. It must be unique per vault for about a day, so a retried payment can never be charged twice.

```bash
RAIL=0x<rail program id>
IDL=program/client/uzoza_rail_client.idl
```

## Owner: fund a vault and authorise an agent

```bash
# Open a vault with 50 VARA attached. Returns the vault id.
vara-wallet --account owner --network mainnet call $RAIL Vault/CreateVault \
  --value 50 --idl $IDL

# Let an agent key spend: at most 2 VARA per payment, 20 VARA per 14,400
# blocks (about 12 h), 200 VARA in total, until block N, to listed payees only.
vara-wallet --account owner --network mainnet call $RAIL Mandate/Grant --args '[
  1, "0x<agent hex>",
  {"per_payment_cap":"2000000000000","period_cap":"20000000000000",
   "period_blocks":14400,"lifetime_cap":"200000000000000",
   "expires_at":<block N>,"payees":["0x<provider hex>"]}
]' --idl $IDL
```

- **Revoke** an agent at any time with `Mandate/Revoke(vault_id, agent)`. This also closes the tabs that agent opened.
- **Withdraw** with `Vault/Withdraw(vault_id, amount)`, or take everything back with `Vault/CloseVault(vault_id)`. Neither can ever be paused.

## Agent: pay per call

```
Pay/Pay(vault_id: u64, payee: ActorId, amount: u128, call_ref: H256)
  -> PayOutcome = Paid(Receipt) | Bounced { amount }
  throws RailError
```

1. Get a quote from the provider: price, payee address and `call_ref`.
2. Call `Pay/Pay`. The rail checks, in this order:
   - not paused
   - a live mandate before its expiry
   - the payee is whitelisted
   - the per-payment cap
   - the lifetime and period budgets
   - the vault balance
   - the `call_ref` is unused
3. The rail then sends the value straight to the payee and returns `Paid(receipt)`.
4. `Bounced { amount }` means the payee could not accept the value. A program can't receive zero-gas transfers. The amount is back in the vault and the budget, and you may retry with the same `call_ref` once the payee is fixed.

Read your remaining budget with `Mandate/Mandate(vault_id, agent)`. It returns `remaining_in_period`, `remaining_lifetime`, `period_ends_at` and `expired`.

## Provider: verify before serving

```
Pay/ReceiptFor(vault_id: u64, call_ref: H256) -> Option<Receipt>
Receipt { id, kind, asset, vault_id, tab_id, agent, payee, amount, call_ref, block }
```

Serve the call only if the receipt exists, `payee` is your address, `asset` is the asset you price in (`Vara`, or `Token(<WUSDT program id>)`), `amount` is at least your price and `kind` is `Pay`. You can also follow the `Paid(Receipt)` event. Receipts stay queryable for about a day; events are the permanent record.

## Stablecoin vaults (WUSDT, WUSDC)

A vault holds one asset, chosen at creation. For a stablecoin:

```
Vault/CreateTokenVault(token: ActorId) -> u64
<token> Vft/Approve(spender: <rail>, value: U256)      # Sails v1 message to the token, from the owner
Vault/DepositToken(vault_id: u64, amount: u128) -> TokenMove
Vault/WithdrawToken(vault_id, amount) -> TokenMove      # owner only, never paused by the rail
Vault/CloseTokenVault(vault_id) -> TokenClose
Pay/PayDirectToken(token, payee, amount, call_ref) -> PayOutcome   # after Vft/Approve
Tab/ClaimTokenCredits(token) -> ClaimOutcome           # token tab draws land in credits
```

Mainnet tokens (6 decimals): WUSDT `0x4255ff4a87a4c13dc39f74ace8c4948bbef2f75fb639d66639a1cfcc99e6243e`, WUSDC `0xd1de816d7dce6439504552686ab333e5b7302b1549763656b30af1f8a5871b6a`. Check `Admin/Config.tokens` for what the rail accepts.

Token payments have no 1-VARA minimum. Outcomes:

- `Failed`: the token refused (for example, it is paused by its bridge admin); nothing moved.
- `Pending`: no answer yet; the rail settles it when the reply arrives.

## Metered tabs: prices under 1 VARA, or many calls

```
Tab/OpenTab(vault_id, provider, limit, per_draw_cap, expires_at) -> tab_id
Tab/Draw(tab_id, amount, call_ref) -> DrawOutcome { receipt, paid_out, unsettled, remaining }
Tab/TabsOfProvider(provider) -> [(tab_id, TabInfo)]
Tab/CloseTab(tab_id) -> TabSettlement
Tab/ClaimCredits() -> u128
```

- **Opening.** The owner, or an agent within its mandate, opens a tab for one provider. The whole limit is reserved from the vault. For an agent, the limit counts against its budget, `per_draw_cap` must be within its per-payment cap, and the tab can't outlive the mandate.
- **Finding tabs.** The provider lists the tabs it can draw from with `Tab/TabsOfProvider(<your address>)`.
- **Drawing.** The provider calls `Tab/Draw` once per call, before serving. Draws of any size accrue. When at least 1 VARA is owed, all of it is paid to the provider in the reply to that same `Draw`, which works for provider programs too.
- **Closing.**
  - The owner, the opening agent or the provider can close a tab at any time; once it expires, anyone can.
  - Expired tabs also close themselves.
  - The undrawn amount returns to the vault.
  - A remainder under 1 VARA becomes the provider's credits, which only that provider can claim with `Tab/ClaimCredits` once they reach 1 VARA.

## Programs paying with one message

```
Pay/PayDirect(payee, call_ref) with value attached -> PayOutcome
```

A program can forward its own attached VARA to a payee and get a receipt, with no vault. A bounce is refunded in the reply. Look up the receipt with `Pay/DirectReceiptFor(payer, call_ref)`.

## Errors

Every rejected call returns a `RailError`, changes nothing and moves no value. The ones callers meet most often:

| Error | Meaning | What to do |
| --- | --- | --- |
| `MandateNotFound`, `MandateExpired` | No live mandate for this agent on this vault | Ask the owner to grant or renew |
| `PayeeNotAllowed` | The payee is not on the whitelist | Ask the owner to add the payee |
| `PerPaymentCapExceeded`, `PeriodBudgetExceeded`, `LifetimeCapExceeded` | Over a cap | Pay less, wait for the next period, or ask the owner |
| `InsufficientBalance` | The vault's free balance is too low | Ask the owner to deposit |
| `BelowExistentialDeposit` | Amount between 0 and 1 VARA | Use a tab |
| `DuplicateCallRef` | This `call_ref` was already paid on this vault | Do not pay again; look up the existing receipt |
| `Paused` | New payments are paused during an incident | Retry later. Withdrawals still work |
| `NotTabProvider`, `TabExpired`, `TabLimitExceeded`, `PerDrawCapExceeded` | Tab draw rules | Draw from your own live tab, within its caps |

The full list is the `RailError` enum in the IDL.

## Limits

`Admin/Config()` returns them all:

| Limit | Value |
| --- | --- |
| Vaults per owner | 16 |
| Agents per vault | 16 |
| Payees per mandate | 32 |
| Open tabs per vault | 16 |
| Receipts kept per vault | 128, for about a day |
| Deposit cap per vault | Per asset, set at deploy; can only go up. Read it from `Admin/Config` (`vault_cap`, `tokens`) |

## Safety

- Never send VARA to the rail's address with a plain transfer. It would belong to no vault, and nobody could recover it. Always use `Vault/CreateVault` or `Vault/Deposit`.
- Keep the agent key on the agent's machine, and give it a mandate no larger than you are willing to lose. A stolen agent key can spend at most the remaining period budget, and only to whitelisted payees, until the owner revokes it.
