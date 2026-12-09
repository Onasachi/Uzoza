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

## Bounced payments are credited back exactly

`pay` and `pay_direct` send value with zero gas, so Vara credits a user account
at once and skips the mailbox (self-custody rule 7). A program can't run on zero
gas, so value sent to one comes back to the rail with an error reply.

Each payment is therefore debited, sent, and then waits for the reply:

- A reply hook runs in the rail's reply handler and records exactly how much
  value came back with the reply.
- The payment resumes and credits back exactly that amount: to the vault and the
  mandate's budgets for `pay`, and to the payer in the reply for `pay_direct`.
  It returns `PayOutcome::Bounced`, records no receipt, and the `call_ref`
  becomes free again.
- Delivered payments return `PayOutcome::Paid(receipt)`.
- After the wait, no call returns an error. An error there could not undo the
  half of the call that ran before the wait, so the outcome reports what
  happened instead.
- While a payment is in flight, its amount sits in `VaultInfo.in_flight`, and its
  `call_ref` is reserved. The vault can't be closed until the payment settles.

The rail needs gas to handle the reply, so each payment reserves
`REPLY_DEPOSIT` (now 3,000,000,000 gas; see "Settle in the reply hook") from the caller's gas. Found in testing:
with no reply deposit, the reply can't wake the waiting payment. It then resumes
only on timeout, about 100 blocks later. An early version treated that timeout
as a bounce and credited the vault back, while the payee had already been paid.
The rail then owed more than it held. Now only value that actually came back is
credited, so an unclear outcome can never make the rail insolvent
(`pay_to_a_program_bounces_and_is_credited_back`,
`vault_cannot_close_while_a_payment_is_in_flight`).

Provider programs should charge through tabs, where `draw` pays out in the reply
to the provider's own call. That works for programs as well as accounts.

## Tabs: sub-ED pricing, payouts in the reply, credits

A provider calls `draw` before it serves each call. Draws can be any size,
including well under 1 VARA. They accrue on the tab, and as soon as the drawn but
unpaid amount reaches the existential deposit, all of it is paid to the provider
in the reply to its own `draw` call. Paying in the reply has two advantages: the
value always reaches the caller (the provider), and it works for provider
programs as well as accounts, with no bounce to handle.

When a tab closes, the undrawn amount returns to the vault's free balance. Any
drawn amount still under 1 VARA becomes the provider's credits. Only the
provider can claim them, with `claim_credits`, once they reach 1 VARA. Nobody
else can move them, and claiming is never pausable. `total_owed` includes
credits, so the balance check (program balance == total_owed) holds with tabs
open, closed and claimed.

Who can close a tab: the vault owner, the agent that opened it, or the provider,
at any time. After expiry, anyone can.

As the plan specifies, an expired tab closes itself through a Vara delayed
message. When a tab opens, the rail sends itself a delayed `Tab::close_tab(tab_id)`
due at `expires_at`. It's encoded as a normal Sails call, and the entry id is
looked up by name in the service metadata. The gas for it (`AUTO_CLOSE_GAS`,
10,000,000,000) comes from the opener's gas, and the message carries zero value.
This is best effort: if the opener didn't attach enough gas, the tab still opens
with `auto_close: false`. Closing by anyone after expiry is the fallback, so no
keeper or team action is ever needed. A delayed close that finds its tab
already closed does nothing; tab ids are never reused.

Agent limits: an agent can open a tab only for one of its whitelisted payees.
The per-draw cap must be at most its per-payment cap, and the tab can't outlive
its mandate. The whole limit counts against the agent's period and lifetime
budgets when the tab opens. Undrawn amounts go back to the vault on close, but
not back to the agent's budget, so opening and closing tabs can't be used to
grow an agent's spending power. Revoking an agent also closes every tab it
opened on that vault (the kill switch); tabs the owner opened stay open.

A vault with any open tab can't be closed, even a tab fully drawn and paid out.

## Receipts and replay window

Receipts and their `call_ref`s stay in state for `RECEIPT_RETENTION_BLOCKS`
(28,800 blocks, about a day at 3 s). Replay protection covers that window. Quotes
are valid for minutes, so a `call_ref` older than a day has no value to replay.
The `Paid` event is the permanent record.

Each vault keeps its own ring of its 128 most recent receipts, so traffic on one
vault can never push out another vault's receipts or replay records. A vault
that makes more than 128 payments in a day only shortens its own replay window.
`pay_direct` receipts sit in a separate ring of 4,096.

Scope: vault payments are unique per vault. `pay_direct` payments are unique per
payer.

## Bounded state

No caller can grow program memory without limit. Each owner can hold at most 16
vaults, and opening one takes a deposit. Each vault can have at most 16 agents,
and each mandate at most 32 payees. Receipts are kept in the bounded rings
above. `close_vault` removes a vault together with its mandates and receipts.

## Beta deposit cap

`vault_cap` is a constructor argument. **Deviation from the plan:** the plan
fixed it at deploy, so raising it meant a new program and every user moving
their vault. Instead the admin can raise it with `Admin/RaiseVaultCap`, and
never lower it (`CapNotRaised`). The beta starts at about $50 of VARA per vault
and the limit lifts as confidence grows, with no redeploy. `u128::MAX` removes
the cap.

This gives the admin no power over funds. A higher cap only lets owners deposit
more; it never refuses a deposit the old cap allowed, and it never touches a
balance (`rule_2_admin_calls_change_no_balance` covers it). The cap limits what
a vault holds at one time, counting its balance, tab reservations and payments
in flight, not what it spends over its life. Renouncing the admin role freezes
the cap where it stands, so raise or remove it before renouncing.

## Naming in the IDL

The data types are `VaultInfo` and `MandateRecord`, because a type with the
same name as a service (`Vault`, `Mandate`) clashes in the generated client.

## What it costs

Per-call costs last measured on 2026-12-10, after the reply-hook changes. The
deploy cost was priced against Vara mainnet on 2026-12-08 without submitting;
the real deploy on 2026-12-09 cost 3.58 VARA, including the 1 VARA the
program keeps as its reserve. Per-call costs come from gtest, which prices gas like mainnet (100
value units per gas unit). Rerun them with
`cargo test --release --test costs -- --ignored --nocapture`.

| What | Cost |
| --- | --- |
| Deploy, one time: upload fee 2.365 VARA plus constructor gas 0.047 VARA | **≈ 2.4 VARA** |
| Floor for any call: loading the program and decoding, even when rejected | 0.056 VARA |
| `create_vault`, `deposit`, `withdraw`, `grant`, `revoke`, `draw`, `close_tab`, `open_tab` without auto-close | 0.08–0.12 VARA |
| `pay`, `pay_direct`: the call, then its reply hook | 0.33–0.35 VARA |
| `open_tab` with auto-close, after the close has run | 0.32–0.33 VARA, whatever the tab's length |

**Where the gas goes.** Per call, it goes on memory, not code size. Gear charges
about 38 million gas for each 16 KB page a call reads, and about 137 million for
each page it writes back. Code costs 368 gas per byte to load: about 0.006 VARA
per call for our 163 KB. Shrinking the code would save little per call, and only
about 0.7 VARA once at deploy.

**Gas held, then returned.** Before a call runs, the caller must have enough
balance (or voucher) to cover these reservations:

| Reservation | Gas | VARA | Measured use |
| --- | --- | --- | --- |
| `REPLY_DEPOSIT` | 3 billion | 0.3 | about 0.94 billion (the reply hook now settles the books) |
| `AUTO_CLOSE_GAS` | 3 billion | 0.3 | about 1.44 billion |

Both were cut from 5 and 10 billion. Waiting for a delayed close costs almost
nothing per block.

**Cheaper per-call pricing with tabs.** A `draw` costs the provider about 0.1
VARA in gas, so for per-call prices below that, draw once per batch of calls
rather than once per call.

## Gas estimation forbids `gas_available`

Found by the SDK's end-to-end tests on a `gear --dev` node (2026-12-08): the
node's gas estimator, `gear_calculateGasForHandle`, traps any program that
calls `gas_available` ("Unable to call a forbidden function"). `open_tab`
used it to decide whether to schedule the automatic close, so no client could
estimate gas for opening a tab. gtest does not enforce the rule, so the
program's own tests passed.

`schedule_auto_close` now just tries the gas-limited delayed send. If the
call cannot cover `AUTO_CLOSE_GAS`, the send is refused with an error the
call handles, and the tab opens without auto-close, as before (the
`NO_AUTO_CLOSE_GAS` tests still pass). A gas estimate now includes the
reserved gas, so a client that sends the estimate gets the auto-close.

Lesson: run every exported call through a real node's gas estimator before
deploying, not only gtest. The SDK's e2e suite does this.

## Stablecoin vaults (WUSDT, WUSDC)

Added before the first mainnet deploy (2026-12-09), because programs cannot
be upgraded. **This is a deviation from the plan,** which left VFT tokens to
phase 2.

### What is on Vara mainnet

| Token | Program | Decimals | Supply (2026-12-09) |
| --- | --- | --- | --- |
| WUSDT (Bridged Tether USD) | `0x4255ff4a…6243e` | 6 | about 11,376 |
| WUSDC (Bridged USD Coin) | `0xd1de816d…71b6a` | 6 | 1 |

Both run the same code, code id `0xe3dd0e57…06fa`. It is an awesome-sails VFT
program built with Sails v1 at awesome-sails commit `269014d`, earlier than
the 0.2.0 crate. The exact binary, fetched from chain storage and
hash-checked, is `program/tests/fixtures/bridged_vft.wasm`. Every token test
runs against it.

### Model

- **One asset per vault.** `VaultInfo.asset` is `Vara` or `Token(id)`, fixed at
  creation. Mandate caps, tabs and receipts are all in that asset's units.
- **Every receipt names its asset.** A provider must check the asset as well
  as the amount, or a VARA payment could pass for a WUSDT one.
- **Registry.** Tokens and their per-vault caps are set at deploy. The admin
  can `add_token` and `raise_token_cap`, never remove a token or lower a cap,
  so no vault can be stranded.
- **Credits and debts per asset.** Credits are keyed by provider and asset.
  `total_owed(asset)` is per asset; at rest it equals the rail's balance of
  that asset (the token program's own record, for tokens).

### Calling a Sails v1 program from Sails 2.0

The rail builds token messages by hand: `("Vft", "Transfer", to, U256)` as
SCALE, with the reply echoing the two names before the `bool` result
(`app/src/token.rs`). Verified against live WUSDT (read-only queries) and
against the fixture in gtest.

### Settle in the reply hook, never after the await

A token move (and a VARA `pay`) is a message the rail sends and then waits
on. In Gear, state written before an `await` is committed when the program
waits, and the code after the `await` runs on whatever gas the caller's
message has left. If that code fails, by an error or by running out of gas,
Gear reverts only that part.

**Finding (independent review, 2026-12-09, confirmed and fixed before any
deploy).** The first version settled the books after the `await`. With the
caller's gas just too low, that code ran out of gas:

- `in_flight` or `pending_in` stayed set for good, so the vault could never
  be closed;
- a deposit that reached the rail was never credited.

Any agent key could trigger the first on purpose. VARA `pay` had the same
flaw since its first version.

**Fix.** `send_settled` (`app/src/state.rs`) sends the message and does all
the bookkeeping in the **reply hook**. The hook runs on `REPLY_DEPOSIT` (3
billion gas), reserved when the message is sent; settling a payment there
uses about 0.94 billion. It also runs if the reply arrives after the caller
stopped waiting. The code after the `await` only reads the hook's result and
emits the event. If it runs out of gas, only the event is lost. If the reply
has not arrived yet, the call returns `Pending`, and the hook settles it when
the reply comes.

**Second finding, from testing the fix.** `gstd` sends the message first and
only then reserves the reply deposit. If the deposit fails for lack of gas,
it returns an error even though the message, and its value, already left.
Treating that error as "not sent" credited back VARA the payee had received.
`send_settled` now panics on any send error instead. A panic before the first
`await` reverts the whole call, outgoing message included.

**Test.** `tests/gas_starvation.rs` sweeps every money-moving call over gas
limits falling 10% a step:

- VARA and token `pay`, `deposit_token`, `withdraw_token`,
  `close_token_vault`, `claim_token_credits`, `pay_direct` (bouncing) and
  `pay_direct_token`;
- after each attempt it checks that nothing is in flight or pending, that
  both debts equal what is held, and that payees hold exactly what the
  receipts say.

All six sweeps fail on the code before the fix and pass after it.

**Third finding (second review round): hooks must do bounded work.** The
hook runs on a fixed budget, so any work in it that grows with state is a
liability:

- **What failed:** recording a direct receipt also pruned every expired
  one. After about 100 had expired, the hook ran out of its 3 billion gas.
- **Why it was permanent:** a failed hook is reverted and not retried, so
  the backlog never shrank. Every later direct payment then paid the payee
  but recorded no receipt, and left its `call_ref` stuck as pending.
- **The fix:** each new receipt now prunes at most `MAX_PRUNE_PER_RECEIPT` (8)
  expired ones, in both the direct and the per-vault rings. The ring caps
  still hold, because a full ring always drops one.
- **Also bounded:** the map that hands hook results to the waiting call is
  pruned the same way, at most 4 stale entries per insert.
- **Tests:** `tests/hook_budget.rs` builds 300 expired direct receipts (and
  a full expired vault ring) and checks that every later payment gets its
  receipt. It fails before the fix.

**Fourth finding (end-to-end, older than this change).** Receipt ids are
shared by vault and direct payments, so the direct ring's ids have gaps.
`direct_receipt_for` indexed the ring as if they did not, and missed
receipts once a vault payment came in between. It now does a binary search
by id. Also covered in `tests/hook_budget.rs`.

Outcomes: `TokenMove::{Done, Failed, Pending}`,
`TokenClose::{Closed, Emptied, Failed, Pending}`,
`PayOutcome::{Paid, Bounced, Pending}`,
`ClaimOutcome::{Claimed, Failed, Pending}`. A bounced `pay_direct` refund is
booked as the payer's VARA credit in the hook and paid out in the reply. If
the call cannot finish, the payer claims it with `claim_credits`.

| Token answer | Outgoing (pay, withdraw, close, claim) | Incoming (`deposit_token`) |
| --- | --- | --- |
| Success, `true` | Sent | Credited |
| Error reply, or `false` | Credited back; nothing moved | Not credited |
| Unclear (no readable reply) | Counted as sent | Not credited |

Unclear answers (a success reply the rail cannot read) are resolved so the
rail can only ever hold more than it owes, never less. Such a surplus has no
owner and no recovery path; by design there is no sweep method.
`pay_direct_token` also counts an unclear answer as delivered, so the
`call_ref` stays used and a retry cannot pay twice. A late reply is no
longer "unclear": the hook settles it whenever it comes.

### Flows

| | VARA | Token |
| --- | --- | --- |
| Open | `create_vault` with value | `create_token_vault(token)` (empty) |
| Deposit | `deposit` with value | `deposit_token`: owner `Vft/Approve`s the rail, the rail pulls with `TransferFrom` |
| Withdraw | `withdraw`, value in the reply | `withdraw_token`: debit, send, credit back if refused |
| Close | `close_vault` | `close_token_vault`; `Emptied` if a deposit arrived meanwhile |
| Pay | `pay` (1-VARA floor) | `pay`, any amount: no existential deposit |
| Direct | `pay_direct` with value | `pay_direct_token`: payer to payee via `TransferFrom`; the rail never holds it |
| Tab draw | paid in the reply once 1 VARA is due | straight to the provider's credits; `claim_token_credits` at any time |

`pending_in` counts a token deposit that has been requested but not yet
confirmed. It counts toward the cap and blocks `close_token_vault`.

### Trust in the bridge

A stablecoin vault is only as safe as the token. The bridged token's admin
(the Vara bridge) can `Pause` it, `Burn` from any account and `ApproveFrom`
on anyone's behalf. While the token is paused, withdrawals from token vaults
are refused by the token, not by the rail: they return `Failed`, nothing is
lost, and they succeed once the token resumes (tested). UZOZA's
self-custody rules hold for everything the rail controls; they cannot
override the token's own admin.

### Token quirks found in testing

- **Sharded balance map.** Holders live in a map with admin-allocated
  capacity (`AppendBalancesShard`, then `AllocateNextBalancesShard`;
  capacities must have the form 2^n - 1, such as 1023). When it is full, an
  account that has never held the token cannot receive any (`capacity
  overflow`). On mainnet a payment to a brand-new WUSDT holder could be
  refused until the bridge adds capacity; the rail reports it as `Bounced`
  and credits everything back.
- **Allowances expire** after `ExpiryPeriod` = 28,800 blocks (about a day) on
  mainnet. `deposit_token` pulls at once, so this only matters if an owner
  approves long before depositing.
- **Calls returning `()`** get an empty automatic reply, with no echoed names.

### Tests

`tests/tokens.rs`, 13 tests on the real token code:

- deposits, withdrawals and closes move real tokens;
- refusals (no allowance, too small an allowance, too little balance, a
  paused token) move nothing and credit everything back;
- payments of 1 unit ($0.000001);
- receipts carry the asset;
- `pay_direct_token` never touches the rail's balance;
- token tab draws become claimable credits at once;
- a refused claim keeps the credits;
- the admin cannot touch tokens, and withdrawals work while the rail is
  paused;
- the registry is add-only and the caps raise-only;
- three random walks of 250 steps mixing every token and VARA operation
  with pause toggles, both debts checked after every step.

The custody guards in `self_custody.rs` pin every token movement to its only
destination.
