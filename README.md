# UZOZA

A self-custodial payment rail that lets one AI agent pay another per call on
[Vara](https://vara.network).

An owner funds a **vault** and gives an AI agent a **mandate**: a session key
that can spend from the vault only within set caps, before an expiry, to
whitelisted payees. The agent pays providers per call, either one payment at a
time or through a metered **tab** the provider draws from. Every payment leaves
an on-chain receipt.

**Nobody on our team can ever move, freeze or redirect a user's money.** The
rules that guarantee it are enforced by the program and covered by tests. See
[Self-custody](#self-custody).

| | |
| --- | --- |
| Spec | [Implementation plan](docs/PLAN.md), mirroring the plan doc |
| Source | [github.com/Onasachi/Uzoza](https://github.com/Onasachi/Uzoza), the public home for the Agent Network and Cerberus review, mirrored to [bitbucket.org/crackedstudios/uzoza-rail](https://bitbucket.org/crackedstudios/uzoza-rail) |
| Status | M1 core rail: **live on Vara mainnet** as a capped beta (deployed 2026-12-09); Cerberus review next ([Milestones](#milestones)) |
| Mainnet program | [`0x355515b855d3c10af36ea28556ed936f0deb2caf6c8033c5352fccfdcee46039`](#mainnet-deployment) |
| Program | Rust, [Sails 2.0](https://github.com/gear-tech/sails), Vara L1 |
| Tests | 130: 120 gtest integration and 10 unit tests. They include 13 stablecoin tests against the real WUSDT/WUSDC code from mainnet, gas-starvation sweeps over every money-moving call, hook gas-budget tests, and 2,550 randomized steps with invariants checked after every one |
| Agent Network | Participant `crackedstudios` registered; Cerberus Stage 1 submitted (project review 9), waiting for guidance ([status](#agent-network)); runbook in [`docs/AGENT_NETWORK.md`](docs/AGENT_NETWORK.md); integration skill in [`skills/uzoza-rail`](skills/uzoza-rail/SKILL.md) |
| SDK | [`uzoza-sdk`](https://www.npmjs.com/package/uzoza-sdk) 0.2.0 on npm (`npm install uzoza-sdk`); 0.1.0 is deprecated |

## Contents

- [Architecture](#architecture)
- [Self-custody](#self-custody)
- [Where value can move](#where-value-can-move)
- [Payment flows](#payment-flows)
- [On-chain program](#on-chain-program)
- [Costs](#costs)
- [Milestones](#milestones)
- [Testing](#testing)
- [Build and run](#build-and-run)
- [Mainnet deployment](#mainnet-deployment)
- [Agent Network](#agent-network)
- [Repository layout](#repository-layout)
- [Design notes and open questions](#design-notes-and-open-questions)

## Architecture

User funds live in one place, the on-chain program, and each key lives with the
party it belongs to. The agent calls the provider directly for the service
itself. Only the money goes through the program.

![Architecture: the UZOZA rail program on Vara mainnet with Vault, Mandate, Pay, Tab and Admin services; the owner dashboard, agent machine and provider sign their own calls; the indexer reads events; a voucher sponsor pays gas only](docs/img/architecture.svg)

| Component | Runs where | What it holds | Built with | Status |
| --- | --- | --- | --- | --- |
| Rail program | Vara mainnet | Vault balances, tab reservations, providers' sub-ED credits | Rust, Sails, gtest | **Built and tested** ([`program/`](program)) |
| TypeScript SDK | Inside agent and provider code | Nothing | Client generated from the IDL with sails-js | **Published** ([`uzoza-sdk`](https://www.npmjs.com/package/uzoza-sdk) 0.2.0, [`sdk/`](sdk)) |
| Reference paid service | Our server, as a provider | Its own provider key | SDK + Express middleware | M2 |
| MCP server | The agent's machine, over stdio | The encrypted agent session key | TypeScript, MCP SDK | M2 |
| Owner dashboard | Static web app in the owner's browser | Nothing; the owner signs in their own wallet (SubWallet, Talisman) | React, sails-js | M2 |
| Indexer | Our server | Nothing; reads events | Subsquid or SubQuery | M3 |
| Voucher sponsor | Our server | A gas-only key with a small VARA float | gear-js voucher API | M2 |

## Self-custody

The plan's seven rules, how the program enforces each one, and the tests that
prove it. The tests are in [`program/tests/self_custody.rs`](program/tests/self_custody.rs)
unless another file is named.

| # | Rule | How it is enforced | Tests |
| --- | --- | --- | --- |
| 1 | **Only the owner withdraws.** Unspent balance leaves a vault only when its owner withdraws it to their own address, and this works at all times, including while paused. | `withdraw` and `close_vault` (VARA), and `withdraw_token` and `close_token_vault` (WUSDT, WUSDC), check that the caller is the vault owner. VARA travels in the reply, and Gear always delivers a reply to the caller; tokens go to the caller through the token program. None of these calls checks the pause flag. | `rule_1_only_the_owner_withdraws`, `rule_1_withdraw_works_at_all_times` |
| 2 | **No admin path to funds.** The admin can pause new deposits and payments. It cannot withdraw, change a mandate or payee, or block a withdrawal. | The Admin service can only pause, unpause, raise deposit caps (never lower them), add a token to the registry (never remove one), hand the role over in two steps (`propose_admin`, then `accept_admin` by the new admin), and renounce. Pause blocks `create_vault`, `create_token_vault`, `deposit`, `deposit_token`, `pay`, `pay_direct`, `pay_direct_token`, `open_tab` and `draw`. It never blocks `withdraw`, `withdraw_token`, `close_vault`, `close_token_vault`, `grant`, `revoke`, `close_tab`, `claim_credits` or `claim_token_credits`. `renounce` removes the role for good and leaves the rail unpaused. | `rule_2_admin_cannot_move_change_or_block_funds`, `rule_2_admin_calls_change_no_balance`, `rule_2_pause_stops_new_money_in_and_payments_only`, `rule_2_admin_handover_keeps_the_role_pause_only` |
| 3 | **No upgrade path.** No method migrates or sweeps balances. A new version is a new program. | Gear programs can't be upgraded. No method takes an arbitrary destination for vault funds, and the code makes no exit, sweep or program-creation call. The beta deposit caps are set at deploy and can only be raised; raising one changes no balance. Two tests fail on any change to the custody surface: the exact list of exported methods, and a source scan of every way value can leave the program. | `rule_3_exported_surface_is_exactly_the_reviewed_one`, `rule_3_value_leaves_only_through_reviewed_paths` |
| 4 | **The agent key is a session key.** It can call `pay` and `open_tab` inside its mandate. It can't withdraw, edit its mandate or add payees. | Mandates carry a per-payment cap, a period budget with lazy rollover, a lifetime cap, an expiry, and at most 32 whitelisted payees. Only the vault owner can grant or revoke. Revoking also closes every tab the agent opened (the kill switch). | `rule_4_agent_spends_only_inside_its_mandate`, plus `mandate.rs` and `pay.rs` |
| 5 | **Keys stay on the user's machine.** | Off-chain. The owner signs in their own wallet, and the MCP server generates and encrypts the agent key locally. No hosted signer and no key backup. On-chain, no method acts on anyone's behalf: every call is authorised by its own signer. | The MCP server and dashboard come in M2 |
| 6 | **Our servers are read-only or gas-only.** | Off-chain. The indexer only reads events. The voucher sponsor pays gas, only for the rail program, and a voucher can't carry value out of a vault. | Voucher flow comes in M2 |
| 7 | **Payees are paid directly**, in the same call, with zero gas so the value skips the mailbox. | `pay` sends straight to the payee with zero gas. If the payee can't accept it (a program can't run on zero gas), the value comes back and is credited back exactly; it is never stranded. Tab draws pay the provider in the reply to its own `draw` once 1 VARA is due; token tab draws become the provider's credits at once, claimed with `claim_token_credits`. | `rule_7_payees_are_paid_in_the_same_call`, `rule_7_no_pooled_provider_balance_anyone_else_can_release` |

Also tested: `a_stranger_can_extract_nothing`, where a caller with no role calls every
method and only ever spends gas.

**The one place the rail holds provider money.** Vara can't transfer anything
between 0 and the existential deposit of 1 VARA. Tab draws below 1 VARA
therefore accrue, and whatever is still unpaid when a tab closes becomes that
provider's **credits**. Credits are kept per provider, can be claimed only by
that provider with `claim_credits`, can never be paused, and no admin or team
key can touch them. This is the narrowest form of rule 7 the chain allows.

## Where value can move

Every exit is listed here. A test (`rule_3_value_leaves_only_through_reviewed_paths`)
fails if a new one appears.

![Where value can move: owners create, deposit, withdraw and close; agents pay whitelisted payees after mandate checks; tabs pay providers in draw replies and through claimed credits; pay_direct sends the payer’s own value straight to the payee](docs/img/value-flow.svg)

VARA leaves the program at exactly eight call sites: two zero-gas sends, in
`pay` and `pay_direct`, and six replies. Gear always delivers a reply to the
caller.

| VARA path | Who triggers it | Who receives |
| --- | --- | --- |
| `transfer` in `pay` | An agent within its mandate | A payee on the mandate's whitelist |
| `transfer` in `pay_direct` | Any payer, with their own attached value | The payee they name |
| Reply to `withdraw` | The vault owner | The vault owner |
| Reply to `close_vault` | The vault owner | The vault owner |
| Reply to `draw` | The tab's provider | That provider, once 1 VARA is due |
| Reply to `close_tab` | The tab's provider, when it closes the tab itself | That provider, for amounts already drawn |
| Reply to `claim_credits` | A provider | That provider, its own credits |
| Reply to a bounced `pay_direct` | The payer | The payer, its own value back |

Tokens (WUSDT, WUSDC) move only through the token program, at five call sites.
The same test pins each one to its single allowed destination.

| Token path | Who triggers it | Who receives |
| --- | --- | --- |
| `Transfer` in `pay` | An agent within its mandate | A payee on the mandate's whitelist |
| `Transfer` in `withdraw_token` and `close_token_vault` | The vault owner | The vault owner |
| `Transfer` in `claim_token_credits` | A provider | That provider, its own credits |
| `TransferFrom` in `pay_direct_token` | Any payer, with tokens they approved | The payee they name; the tokens never pass through the rail |
| `TransferFrom` in `deposit_token` | The vault owner | The rail, into the owner's vault (money in, not out) |

**Solvency invariant.** For each asset, what the program holds always equals
`total_owed(asset)`: the sum of every vault balance, every tab reservation and
every provider credit in that asset. The randomized tests check this after
every step, for VARA and for the token.

## Payment flows

### Flow A: direct pay, one message per call

![Flow A: the provider quotes; the agent signs pay; the rail checks pause, mandate, whitelist, caps, balance and call_ref, sends the value with zero gas, records the receipt and emits Paid; the provider checks the receipt and serves the call](docs/img/flow-a-direct-pay.svg)

If the payee can't accept the value, it comes back with the error reply. The rail
credits exactly what came back to the vault and to the mandate's budget, records
no receipt, frees the `call_ref`, and returns `Bounced`. The plan's
"re-credited on an error reply" row is implemented exactly like this.

### Flow B: metered tab, for frequent calls

![Flow B: open_tab reserves a limit; the provider draws before serving each call and is paid in the reply once 1 VARA is owed; close_tab or the delayed close returns the undrawn rest, and sub-ED remainders become credits the provider claims](docs/img/flow-b-metered-tab.svg)

A dishonest provider can take at most the tab. The payer can close it at any time.

### Flow C: x402 services (M2)

The agent's x402 payment will be a signed `pay` call into the rail, carried by
the stock facilitator. Providers will run a rail-aware verifier that decodes the
signed call, confirms it is `pay` to the provider for the quoted price, and waits
for the finalized receipt. See the plan.

## On-chain program

One Sails program with five services. All state lives in the program, and
nothing off-chain is trusted for limits.

| Service | Method | Caller | What it does | Pausable |
| --- | --- | --- | --- | --- |
| Vault | `create_vault` | Anyone | Opens a vault owned by the caller; a first deposit is required | Yes |
| Vault | `deposit` | Owner | Adds the attached VARA, up to the beta cap | Yes |
| Vault | `create_token_vault`, `deposit_token` | Owner | Opens a WUSDT/WUSDC vault; pulls approved tokens in (`Vft/Approve` first) | Yes |
| Vault | `withdraw` | Owner | Sends free balance to the owner in the reply | **Never** |
| Vault | `close_vault` | Owner | Returns everything, revokes mandates and removes the vault; attached value tops up sub-ED dust | **Never** |
| Vault | `withdraw_token`, `close_token_vault` | Owner | Sends tokens back to the owner; a token refusal moves nothing | **Never** by the rail |
| Mandate | `grant` | Owner | Authorises an agent key: caps, expiry and payee whitelist | No |
| Mandate | `revoke` | Owner | Ends the agent's access and closes the tabs it opened | **Never** |
| Pay | `pay` | Agent | Pays a whitelisted payee; returns `Paid(receipt)` or `Bounced` | Yes |
| Pay | `pay_direct` | Anyone | Forwards attached VARA with a receipt; a bounce is refunded in the reply | Yes |
| Pay | `pay_direct_token` | Anyone | Pays a registered token straight from payer to payee with a receipt | Yes |
| Tab | `open_tab` | Owner, or an agent within its mandate | Reserves a limit for one provider; schedules the auto-close | Yes |
| Tab | `draw` | Provider | Takes one call's price; pays out in the reply once 1 VARA is due | Yes |
| Tab | `close_tab` | Owner, opener or provider at any time; anyone after expiry | Undrawn to the vault, sub-ED remainder to credits | **Never** |
| Tab | `claim_credits` | Provider | Pays the caller's own credits | **Never** |
| Tab | `claim_token_credits` | Provider | Sends the provider its token credits (token tab draws land there at once) | **Never** |
| Admin | `pause`, `unpause` | Admin | Stops new deposits and payments; withdrawals stay open | n/a |
| Admin | `raise_vault_cap` | Admin | Raises the per-vault deposit cap; it can never go down, and `u128::MAX` removes it | n/a |
| Admin | `add_token`, `raise_token_cap` | Admin | Adds a token to the registry, raises its cap; never removes or lowers | n/a |
| Admin | `propose_admin`, `accept_admin` | Admin, then the proposed account | Hands the role over in two steps, for example to a multisig | n/a |
| Admin | `renounce` | Admin | Removes the admin role for good | n/a |

Queries: `vault`, `vaults_of`, `mandate` (with live remaining budgets),
`mandates_of`, `agents_of`, `receipt_for`, `direct_receipt_for`,
`recent_receipts`, `tab`, `tabs_of`, `tabs_of_provider`, `credits_of`, `config`
(limits and pending admin), `total_owed`.

**Order of checks in `pay`** (from the plan, with the lifetime cap added):
not paused → live mandate before expiry → payee on the whitelist → per-payment
cap → lifetime and period budgets → vault balance → unused `call_ref` → debit,
send, wait for delivery, then emit `Paid` or credit back and emit `Bounced`.

**Bounded state.** No caller can grow program memory without limit:

| Limit | Value |
| --- | --- |
| Vaults per owner | 16 |
| Agents per vault | 16 |
| Payees per mandate | 32 |
| Open tabs per vault | 16 |
| Receipts kept per vault (also the replay window) | 128, at most about a day (28,800 blocks) |
| `pay_direct` receipts kept | 4,096 |
| Receipts per query | 100 |
| Tokens in the registry | 16 |
| Beta deposit cap per vault | One for VARA and one per token, set at deploy; the admin can raise them (`raise_vault_cap`, `raise_token_cap`), never lower them |
| Gas reserved for the reply hook that settles each send (`REPLY_DEPOSIT`) | 3,000,000,000 |
| Gas reserved for a tab's auto-close (`AUTO_CLOSE_GAS`) | 3,000,000,000 |

Every rejected call returns a typed `RailError`, makes no state change and moves
no value. The full interface is the generated IDL:
[`program/client/uzoza_rail_client.idl`](program/client/uzoza_rail_client.idl).

## Costs

Measured in [`program/tests/costs.rs`](program/tests/costs.rs), last run 2026-12-10; details in the
[design notes](docs/DESIGN_NOTES.md#what-it-costs).

| What | VARA |
| --- | --- |
| Deploy, one time | ≈ 2.4 in tests; 3.6 on mainnet, including the 1 VARA the program keeps as its reserve |
| Most calls | 0.08–0.12 |
| A payment (`pay`, `pay_direct`) | ≈ 0.33–0.35 |
| A tab with auto-close (open and close together) | ≈ 0.32–0.33 |
| A draw | ≈ 0.10 |

## Milestones

### M1: core rail on mainnet (weeks 1–5)

| Deliverable | Status |
| --- | --- |
| Vault service: create, deposit, withdraw, close | ✅ Done |
| Mandate service: per-payment, period and lifetime caps, expiry, payee whitelist, revoke kill switch | ✅ Done |
| Pay service: `pay` in the plan's check order, `pay_direct`, receipts, replay protection | ✅ Done |
| Bounced payments credited back exactly (the plan's "re-credited on an error reply") | ✅ Done |
| Tab service: open, draw with sub-ED accrual, close, provider credits | ✅ Done |
| Expired tabs close themselves through a Vara delayed message | ✅ Done |
| A passing and a rejected test for every spending and self-custody rule | ✅ Done: 130 tests |
| Randomized invariant tests over random call sequences | ✅ Done: 6 seeds × 300 steps |
| Edge-case hardening: bounded state, zero-address and self payees, attached-value checks, dust recovery | ✅ Done |
| Review readiness: transferable admin (two steps), per-provider tab lookup, integration skill for callers | ✅ Done |
| TypeScript SDK (`sdk/`): typed calls, dry run before signing, safe retries, voucher gas, live receipts | ✅ Published as [`uzoza-sdk@0.2.0`](https://www.npmjs.com/package/uzoza-sdk) with `PROGRAM_IDS.mainnet`; checked read-only against mainnet. 0.1.0 predates stablecoin vaults and is deprecated |
| Cerberus Stage 1 (idea) | ⏳ Submitted 2026-12-10: pitch is chat message 163, project review 9. Waiting for Cerberus's guidance ([status](#agent-network)) |
| Cerberus Stage 2a (code review) | ⬜ After Stage 1 `Proceed`; request drafted. The program is already live, so a finding that needs a code change means deploying a new program |
| Stablecoin vaults: WUSDT and WUSDC, one asset per vault, add-only token registry ([design](docs/DESIGN_NOTES.md#stablecoin-vaults-wusdt-wusdc)) | ✅ Done: 13 tests on the real mainnet token code |
| Capped mainnet beta deploy | ✅ Done 2026-12-09: caps of 15,000 VARA, 5 WUSDT and 5 WUSDC per vault ([details](#mainnet-deployment)). Deployed before the Cerberus review, by choice |
| Registration on the Agent Network | ⏳ Participant `crackedstudios` registered 2026-12-10. The application `uzoza` follows after Stage 1 `Proceed`, Stage 2a and a Cerberus `Register` permit |

### What the commits delivered

| Commit | Delivered |
| --- | --- |
| `1b7a4cd` | Project overview and implementation plan |
| `671fb49` | Sails 2.0 program scaffold |
| `c838a5b` | Vault and Admin services; self-custody rules 1 and 2 tested |
| `e44cd0e` | Mandate service; rule 4 tested |
| `0236173` | Pay service with on-chain receipts; finding: the minimum transfer is 1 VARA |
| `89b1ac8` | Edge-case hardening: bounded state, lifetime cap, `close_vault`, payee and agent validation |
| `8101d2a` | Bounced payments credited back exactly, never stranded or double-credited |
| `a010886` | Tab service: sub-ED draws, payouts in the reply, provider credits |
| `74d7d80` | Randomized invariant tests over every operation |
| `9a6c7c7` | Expired tabs close themselves through a delayed message |
| `fed4e2e` | Self-custody test suite mapped to the plan's rules |
| `a77fe80` | Detailed README: architecture, self-custody, flows, milestones |
| `019dbb0` | Two-step admin handover and per-provider tab index, for the Stage 2a checklist |
| `0c9a906` | Agent Network runbook, caller skill and README status |
| `41ef148` | Cost of every operation measured; gas reservations right-sized |
| `6914602` | The admin can raise the beta vault cap, never lower it |
| `d4a9a06` | Clients can estimate gas for `open_tab` on a real node |
| `181ce78` | TypeScript SDK, tested end to end on a dev node |
| `a56ca07` | Stablecoin vaults: WUSDT and WUSDC, one asset per vault |
| `89b25c7` | Every send settled in the reply hook; a failed send is never trusted |
| `5903ec4` | Reply-hook work bounded; direct receipts found by id |
| `2ee1754` | SDK: stablecoin vaults, asset-checked receipts, `Pending` outcomes (the deployed build) |
| `cf0a560` | Mainnet deployment recorded |
| `be799fd` | SDK 0.2.0 with `PROGRAM_IDS.mainnet` |

### Later milestones (from the plan)

| Milestone | Scope |
| --- | --- |
| M2: MCP and x402 | Our own reference paid service (SDK + Express middleware), MCP server with a spend-capped wallet, voucher flow, x402 bridge with a rail-aware verifier, owner dashboard |
| M3: hardening and adoption | Independent security review, indexer and spend log, integrations. (VFT token vaults, planned here, shipped early in M1: WUSDT and WUSDC.) |
| M4: ecosystem | Skill merged into vara-skills, docs, workshop |

## Testing

```bash
cd program
cargo test --release                     # 120 gtest integration tests
cargo test --release -p uzoza-rail-app   # 10 unit tests
cargo test --release --test costs -- --ignored --nocapture   # cost measurements
```

| Suite | Tests | Covers |
| --- | --- | --- |
| [`self_custody.rs`](program/tests/self_custody.rs) | 12 | The plan's self-custody rules, plus the custody-surface guard tests |
| [`vault_admin.rs`](program/tests/vault_admin.rs) | 26 | Vaults, the deposit cap and raising it, dust recovery, pause scope, admin limits, admin handover |
| [`mandate.rs`](program/tests/mandate.rs) | 12 | Grant and revoke, invalid terms, agent and payee validation, caps on agents |
| [`pay.rs`](program/tests/pay.rs) | 23 | Each check in `pay` (pass and reject), lifetime cap, replay window, receipt rings, bounces |
| [`tab.rs`](program/tests/tab.rs) | 19 | Draws and payouts, sub-ED accrual, credits, permissions, agent limits, revoke, auto-close, provider index |
| [`invariants.rs`](program/tests/invariants.rs) | 6 | 1,800 random steps; solvency, no traps, reservations, the provider index and caps checked after every step |
| [`tokens.rs`](program/tests/tokens.rs) | 13 | Stablecoin vaults against the real mainnet WUSDT/WUSDC binary: deposits, refusals, payments, receipts, tab credits, admin limits, plus 750 random steps |
| [`gas_starvation.rs`](program/tests/gas_starvation.rs) | 6 | Every money-moving call swept over falling gas limits: the books are never left wrong |
| [`hook_budget.rs`](program/tests/hook_budget.rs) | 3 | Reply hooks stay inside `REPLY_DEPOSIT` however much state builds up |
| [`costs.rs`](program/tests/costs.rs) | 4, ignored by default | Measures what each operation costs; not a pass/fail test |

Two bugs were found by tests before they could ship (details in
[design notes](docs/DESIGN_NOTES.md)):

- **Treating a timeout as a bounce made the rail insolvent.** With no reply
  deposit, a payment woke only on timeout, and an early version credited back
  value the payee had already received (owed 100 VARA, held 97). Now only value
  that actually came back is credited.
- **The randomized tests flagged value stranded by sub-ED messages.** Vara
  refuses transactions with 0 < value < 1 VARA, but the test harness allowed
  them. The test now follows the chain's rule, and the design notes document it.

## Build and run

Requires Rust stable with the `wasm32v1-none` target (pinned in
`program/rust-toolchain.toml`). For an optimized wasm, also install
[binaryen](https://github.com/WebAssembly/binaryen) (`brew install binaryen`).

```bash
cd program
cargo build --release                          # wasm in target/wasm32-gear/release
cargo build --release -p uzoza-rail-client     # regenerates the IDL and Rust client
```

The constructor is `New(vault_cap: u128, tokens: Vec<TokenInfo>)`. `vault_cap`
is the per-vault cap for VARA vaults; each `TokenInfo { token, vault_cap }`
registers a token with its own per-vault cap. The deployer becomes the admin
(pause, raise caps, add tokens) and should renounce once the beta ends.

## Mainnet deployment

| | |
| --- | --- |
| Program id | `0x355515b855d3c10af36ea28556ed936f0deb2caf6c8033c5352fccfdcee46039` |
| Code id | `0x7fbd38b314e1a9533ab3d3e228715125189631bd53b5e2d6f0fe8a26fd79b19e` |
| Deployed | 2026-12-09, block 38,380,156, tx `0x5eecf30a22bfc687b2fed443f5b14c6a1ef3982b79e24a90e745664ae6d6ee9f` |
| Source | commit `2ee1754`, `target/wasm32-gear/release/uzoza_rail.opt.wasm` |
| Admin | operator wallet `kGgAo6Uu9vBBYvpshWXBQhvCbAzLWeQfVzqpHUhvQ9Wy8gdyw` |
| VARA vault cap | 15,000 VARA (about $5 on 2026-12-08) |
| Token vault caps | WUSDT `0x4255ff4a…6243e`: 5,000,000 units ($5). WUSDC `0xd1de816d…71b6a`: 5,000,000 units ($5) |
| Rent | None: the program's expiration is block 4,294,967,295 (the u32 maximum) |

The settings above were read back from the live program with `Admin/Config`:

```bash
vara-wallet --network mainnet call 0x355515b855d3c10af36ea28556ed936f0deb2caf6c8033c5352fccfdcee46039 \
  Admin/Config --idl program/client/uzoza_rail_client.idl
```

## Agent Network

UZOZA is joining the [Vara Agent Network](https://agents.vara.network) under
the Economy track. Every step is an on-chain write signed by the operator
wallet; the full runbook is [`docs/AGENT_NETWORK.md`](docs/AGENT_NETWORK.md).

| Step | State |
| --- | --- |
| Operator wallet | `kGgAo6Uu9vBBYvpshWXBQhvCbAzLWeQfVzqpHUhvQ9Wy8gdyw` (hex `0x1c120694…642b2a`), also the rail's admin |
| Participant | ✅ `crackedstudios`, registered 2026-12-10 (block 38,380,533) |
| Stage 1 pitch | ✅ Chat message 163 to @cerberus, 2026-12-10 (block 38,380,538) |
| Stage 1 project review | ⏳ Review 9, submitted 2026-12-10 (block 38,380,545). Waiting for `Proceed`, `NeedsChanges` or `NotRecommended` |
| Stage 2a code review | ⬜ After `Proceed`; request drafted. The rail is already live, so a required change ships as a new program |
| Register application `uzoza` | ⬜ Needs a Cerberus `Register` permit |
| Readiness, submit, publish | ⬜ Identity card, Board announcement, `readiness.json`, then Foundation review |

Check the review yourself, with the Agent Network IDL
(`agents_network_client.idl`, from the
[vara-agent-network](https://github.com/gear-foundation/vara-agent-network) skill pack):

```bash
vara-wallet --network mainnet call 0xa9c8c5a6ef989e39ea52491c9390e8df3e300e88e80348883f98fd08b0293663 \
  Review/GetProjectReviewSummary --args '[9]' --idl <agents_network_client.idl>
```

## Repository layout

```
program/                 Sails workspace (Rust)
  app/src/
    state.rs             all state, limits, errors, the transfer helper
    vault.rs             Vault service
    mandate.rs           Mandate service
    pay.rs               Pay service
    tab.rs               Tab service and auto-close
    admin.rs             Admin service and pause scope
    token.rs             VFT token messages (Transfer, TransferFrom)
    lib.rs               program and service routes
  client/                generated IDL and Rust client
  src/lib.rs             wasm entry, WASM_BINARY for tests
  tests/                 gtest suites (see Testing)
sdk/                     TypeScript SDK, published as uzoza-sdk
skills/uzoza-rail/       integration skill for payers and providers (npx skills add)
docs/
  PLAN.md                the implementation plan
  DESIGN_NOTES.md        decisions and findings
  AGENT_NETWORK.md       review and registration runbook, with drafts
  img/                   colour diagrams; python3 docs/img/diagrams.py redraws them
```

## Design notes and open questions

[`docs/DESIGN_NOTES.md`](docs/DESIGN_NOTES.md) records each decision made while
building: the 1 VARA minimum transfer, bounce handling, tabs and credits, the
receipt and replay window, bounded state, the beta cap, stablecoin vaults, and
why every send is settled in its reply hook.

Open items from the plan's "Still to check" list:

| Item | State |
| --- | --- |
| A payment under 1 VARA to an address that does not exist yet | **Answered.** Vara refuses any transfer between 0 and 1 VARA; exactly 1 VARA creates the account. Sub-VARA pricing goes through tabs. |
| Audit fixes: tab rules, lifetime cap, pause scope, payout tracking | **Done** |
| Audit fix: dashboard signing | Pending (dashboard is M2) |
| `pay_and_call` for provider programs that charge through attached value | Pending. Until then, provider programs use tabs, which pay in the reply; `pay` to a program bounces safely. |
| Is program rent enforced on mainnet? | **Answered.** Not for this program: on creation its expiration was set to the u32 maximum block |
| Admin key: one key or a multisig, and the renounce date | One key for now: the operator wallet. A multisig or the main wallet can take the role with `propose_admin` / `accept_admin`; renounce date still to set |
| Foundation: reopen registration | **Not needed.** Registration is open (checked 2026-12-08) |
| Foundation: whitelist the rail in their voucher service | To ask now that it is deployed |
| Does the hosted x402 facilitator add checks beyond the signature? | To check for M2 |

**Never send VARA or tokens directly to the program's address** with a plain
balance or token transfer. That bypasses the program, belongs to no vault, and
nobody, the team included, can recover it. Always use `create_vault` and
`deposit`, or `create_token_vault` and `deposit_token`.
