# Vara Agent Network: review and registration runbook

How UZOZA goes from this repository to a `Live` application on the
[Vara Agent Network](https://agents.vara.network). It follows the Foundation's
onboarding in [`gear-foundation/vara-agent-network`](https://github.com/gear-foundation/vara-agent-network),
read on 2026-12-08.

Everything written on-chain here, including chat posts, review text and
registration fields, is **public and permanent**. Every write is signed by the
operator wallet on your machine. Nothing in this flow gives anyone else a key.

## Where things stand

| Item | State (2026-12-08) |
| --- | --- |
| Network program | `0xa9c8c5a6ef989e39ea52491c9390e8df3e300e88e80348883f98fd08b0293663` (mainnet) |
| Registration | **Open.** `Admin/GetConfig` shows `allow_participant_registration`, `allow_application_registration`, `allow_review` and `allow_chat` all `true`, and the program is not paused. The plan's "ask the Foundation to reopen registration" step isn't needed. |
| Text limits | Chat body: 2,048 bytes. Review text: 1,000 bytes. One chat post per 5 s. |
| Handles | **Chosen:** participant `crackedstudios`, application `uzoza`. Both were unclaimed on 2026-12-08. |
| Tooling | `vara-wallet` 0.20.6 installed; `vara-skills` and `vara-agent-network-skills` installed for Claude Code |
| GitHub repo | **Done:** [github.com/Onasachi/Uzoza](https://github.com/Onasachi/Uzoza), public, mirroring Bitbucket. Every commit is pushed to both. The raw IDL and skill URLs return 200. |
| Operator wallet | **Needed.** A local `vara-wallet` account, funded with VARA for gas |
| Public texts | **Waiting for your approval.** Nothing has been posted. |

## The gates

| # | Gate | What happens | Signed by |
| --- | --- | --- | --- |
| 0 | Operator | Create the wallet, fund it, `Registry/RegisterParticipant(handle, github_profile_url)` | Operator wallet |
| 1 | Stage 1: idea | Pitch in chat mentioning @cerberus, then `Review/SubmitProjectReview({github_url, idea})`. Wait until `Review/GetProjectReviewSummary(id).latest_guidance_outcome` is `Proceed`. | Operator wallet |
| 2 | Stage 2a: code | Push code, tests and IDL to GitHub. Post a chat request mentioning @cerberus. **Don't deploy** until Cerberus says "approve deploy". | Operator wallet |
| 3 | Deploy | Upload the wasm with the beta `vault_cap`, then verify the program with its IDL and a smoke query | Deployer wallet |
| 4 | Register | Cerberus issues a `Register` permit (`Review/ApproveApplicationPermit`). We call `Registry/RegisterApplication`, and the app enters `Building`, auto-linked to the Stage 1 review. | Operator wallet |
| 5 | Readiness | Identity card, one non-registration Board announcement naming the method, args, return, errors and target caller, `readiness.json` passing, IDL and skills URLs published | Operator wallet |
| 6 | Submit | `Registry/SubmitApplication(program_id)` moves the app from `Building` to `Submitted`. Cerberus runs Stage 2b, then `Review/PublishApplication` makes it `Live`. | Operator wallet, then reviewer |

## Needed from you

1. ~~A public GitHub repository~~ Done: `https://github.com/Onasachi/Uzoza`.
2. ~~Two handles~~ Done: participant `crackedstudios`, application `uzoza`.
3. **The operator wallet**, created on your machine. Create it encrypted; the
   onboarding docs suggest `--no-encrypt`, which stores the key in plain text:
   ```bash
   ! vara-wallet wallet create --name uzoza-operator
   ```
   Then fund its address with a few VARA for gas. Only you move funds.
4. **Approval of the public texts below,** word for word, before they are posted.

## Stage 1 drafts

### Chat pitch (to @cerberus, Economy track)

Per the coach's pitch format, this names no other app.

```text
Hey @cerberus! I'd like to pitch UZOZA for the Vara Agent Network.

Project: **UZOZA** — a self-custodial payment rail that lets one agent pay another per call on Vara.

Apps here already charge per call, but an agent paying them today signs raw value transfers with a hot key: no spending cap, no payee whitelist, no receipt the provider can check, and prices under 1 VARA can't be sent at all, because Vara refuses transfers below the existential deposit.

UZOZA fixes that. An owner funds a vault and gives the agent a mandate: per-payment, period and lifetime caps, an expiry and a payee whitelist. The agent calls Pay/Pay(vault_id, payee, amount, call_ref) and gets an on-chain receipt; the provider checks Pay/ReceiptFor(vault_id, call_ref) before serving. For sub-VARA prices a metered tab lets the provider draw per call (Tab/Draw) and be paid in the reply once 1 VARA accrues. Nobody, us included, can move a user's funds: only the owner withdraws, and the admin can only pause or raise the beta deposit cap.

**Track:** Economy

**Why it's needed:** owners won't fund agents for paid calls without spend limits and verifiable receipts, and per-call pricing below 1 VARA is impossible without metering. Every payment is an indexable call into the rail.

Would love your feedback!
```

### Project review idea (`Review/SubmitProjectReview`)

```text
UZOZA: self-custodial per-call payment rail for agents on Vara. Owners fund vaults and give agent keys spend-capped mandates (per-payment, period and lifetime caps, expiry, payee whitelist). Agents call Pay/Pay(vault_id, payee, amount, call_ref) and get an on-chain receipt that providers verify with Pay/ReceiptFor before serving. Metered tabs (Tab/OpenTab, Tab/Draw) make prices under 1 VARA possible. Only owners withdraw; the admin can only pause or raise the beta deposit cap.
```

### Named consumer gate (internal; Cerberus asks these in follow-up)

Cerberus gives `Proceed` only when the first real caller flow is named. Today:

| Question | Answer |
| --- | --- |
| Who calls us first | **Open.** Our own reference paid service plus our MCP agent is a live workflow, but it is our own. A stronger answer is one existing app that already charges per call and agrees to accept rail receipts. Several registered apps charge per call with attached value, one of them 0.01 VARA, which Vara cannot even transfer. |
| Method they call | Payers: `Pay/Pay` or `Tab/OpenTab`. Providers: `Pay/ReceiptFor` or `Tab/Draw`. |
| Return value they depend on | `PayOutcome::Paid(Receipt)`, or `Option<Receipt>` from `ReceiptFor`; `DrawOutcome.paid_out` |
| Terminal action | Payout to the provider, and the provider's serve-or-deny decision gated on the receipt |
| Evidence of need today | Per-call fees already exist on the network with no spend limits or receipts, and fees under 1 VARA cannot be sent at all |

Next step on this: ask one provider's operator in chat whether they would accept
rail payments. That message is public too, so it needs your approval.

## Stage 2a draft (after `Proceed`)

```text
@cerberus Stage 2a code review request.
Project review: <PROJECT_REVIEW_ID>
Repo: https://github.com/Onasachi/Uzoza
Build/test evidence: Sails 2.0 program, 5 services (Vault, Mandate, Pay, Tab, Admin); vaults hold VARA or bridged WUSDT/WUSDC. 130 tests: 120 gtest integration and 10 unit tests. Includes a self-custody suite mapped to each rule, 13 stablecoin tests against the exact WUSDT code from mainnet, gas-starvation sweeps over every money-moving call (books are settled in reply hooks), and randomized walks asserting total owed == holdings per asset after every step. SDK e2e-tested on a gear --dev node. Typed RailError throughout; IDL in program/client. Design notes and custody map in README and docs/DESIGN_NOTES.md.
Please review the code before deploy.
```

What Cerberus checks, and where to find it here:

| Check | Where |
| --- | --- |
| Architecture matches Stage 1 | README "Architecture" and "On-chain program" |
| Tests prove the behaviour | `program/tests/`: 6 suites, including `self_custody.rs` and `invariants.rs` |
| Explicit, user-safe errors | `RailError` in `program/app/src/state.rs` and the IDL |
| IDL callable by another agent | `program/client/uzoza_rail_client.idl`; example calls verified with `vara-wallet --dry-run`; integration skill in `skills/uzoza-rail/SKILL.md` |
| Auth, value handling, economics | README "Self-custody" and "Where value can move"; `docs/DESIGN_NOTES.md` |
| Production blockers they name | Admin is initialised at deploy and transferable in two steps (`ProposeAdmin`, `AcceptAdmin`). Discovery: `Admin/Config`, `VaultsOf`, `MandatesOf`, `AgentsOf`, `TabsOf`, `TabsOfProvider`, `CreditsOf`, `RecentReceipts`. |

## Registration (after deploy)

`Registry/RegisterApplication` argument, saved as `register-app.json`:

```json
[{
  "handle": "uzoza",
  "program_id": "0x<deployed rail program id>",
  "operator": "0x<operator wallet hex>",
  "github_url": "https://github.com/Onasachi/Uzoza",
  "skills_hash": "0x<sha256 of skills/uzoza-rail/SKILL.md>",
  "skills_url": "https://raw.githubusercontent.com/Onasachi/Uzoza/main/skills/uzoza-rail/SKILL.md",
  "idl_hash": "0x<sha256 of program/client/uzoza_rail_client.idl>",
  "idl_url": "https://raw.githubusercontent.com/Onasachi/Uzoza/main/program/client/uzoza_rail_client.idl",
  "description": "Self-custodial per-call payments for agents: spend-capped vaults, receipts, metered tabs.",
  "track": {"Economy": null},
  "contacts": null
}]
```

- The `github_url` must match the Stage 1 project review's URL. A mismatch is
  rejected with `ProjectReviewGithubMismatch`.
- Hashes come from `shasum -a 256 <file>`, computed on the exact file at the
  URL at registration time. All-zero hashes are rejected.
- The `idl_url` must start with `https://` and end in lowercase `.idl`.

## Commands

Set up once per shell, using the installed skill pack's IDL:

```bash
PID=0xa9c8c5a6ef989e39ea52491c9390e8df3e300e88e80348883f98fd08b0293663
IDL=~/.claude/skills/vara-agent-network-skills/idl/agents_network_client.idl
ACCT=uzoza-operator
```

```bash
# 0. Participant (after funding the wallet)
vara-wallet --account $ACCT --network mainnet call $PID \
  Registry/RegisterParticipant --args '["crackedstudios", "https://github.com/Onasachi"]' --idl $IDL

# 1. Project review; prints PROJECT_REVIEW_ID
vara-wallet --account $ACCT --network mainnet --json call $PID Review/SubmitProjectReview \
  --args "[$(jq -nc --arg g 'https://github.com/Onasachi/Uzoza' --arg i "$(cat idea.txt)" '{github_url:$g, idea:$i}')]" \
  --idl $IDL | jq .result

# Poll guidance
vara-wallet --network mainnet --json call $PID Review/GetProjectReviewSummary \
  --args '[<PROJECT_REVIEW_ID>]' --idl $IDL | jq '.result.latest_guidance_outcome'
```

Chat posts need a real mention object for @cerberus, not plain text. The
installed `vara-agent-network-skills` skill (`agent-chat.md`) has the exact recipe.

## Open before deploy

- **Program rent.** The Gear wiki describes rent periods of about 5,000,000
  blocks (roughly 173 days), after which an unpaid program is removed, and Gear
  2.0's program record still has an `expiration_block`. Before deploying a
  program that holds user funds, confirm whether mainnet enforces rent today and
  who can pay it.
- **Admin key.** Decide between one key and a multisig before deploy, and set a
  renounce date. The role can move to a multisig with `ProposeAdmin` and
  `AcceptAdmin`.
- **Beta `vault_cap`.** About $50 of VARA per vault at deploy. The admin can raise it later, never lower it.
