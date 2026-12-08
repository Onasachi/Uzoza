# UZOZA

A self-custodial payment rail that lets one AI agent pay another per call on [Vara](https://vara.network).

UZOZA has three parts:

| Part | Path | What it is |
| --- | --- | --- |
| Rail program | [`program/`](program) | A [Sails](https://github.com/gear-tech/sails) program that holds vault budgets and enforces every spending rule on-chain |
| TypeScript SDK | `packages/sdk` | Typed client for payers and providers (phase 2) |
| MCP server | `packages/mcp` | Gives Claude, Codex or Cursor a spend-capped wallet (phase 3) |

## Self-custody rules

Nobody on the team can ever move, freeze or redirect a user's money.

1. **Only the owner withdraws.** Unspent balance leaves a vault only through `withdraw`, signed by the owner, to the owner. It works at all times, including while paused.
2. **No admin path to funds.** Admin can pause new deposits and payments. It cannot withdraw, change a mandate or payee, or block a withdrawal.
3. **No upgrade path.** No method migrates or sweeps balances. A new version is a new program.
4. **The agent key is a session key.** It can `pay` and `open_tab` inside its mandate. It cannot withdraw, edit the mandate or add payees.
5. **Keys stay on the user's machine.** No hosted signer, no key backup.
6. **Our servers are read-only or gas-only.**
7. **Payees are paid directly**, in the same call, with zero gas so value skips the mailbox.

See [`docs/PLAN.md`](docs/PLAN.md) for the full implementation plan.

## Layout

```
program/          Sails workspace (Rust)
  app/            business logic: Vault, Mandate, Pay, Tab, Admin services
  client/         generated IDL + Rust client
  src/            wasm entry + WASM_BINARY for tests
  tests/          gtest integration tests
docs/             plan and design notes
```

## Build and test the program

Requires Rust stable with the `wasm32v1-none` target (pinned in `program/rust-toolchain.toml`).

```bash
cd program
cargo build --release
cargo test --release
```
